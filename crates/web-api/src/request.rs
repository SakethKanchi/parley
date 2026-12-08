use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use axum::{
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ipnet::{IpNet, Ipv4Net};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use setup::javascript::{js_string as stringify, js_trim};

use crate::{AppState, Error, Result, auth::SessionUser};

#[derive(Clone)]
pub(crate) struct TrustedProxy(Vec<IpNet>);

impl TrustedProxy {
    pub(crate) fn parse(value: &str) -> io::Result<Self> {
        let value = if value.is_empty() { "loopback" } else { value };
        let mut networks = Vec::new();
        for item in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let named: &[&str] = match item {
                "loopback" => &["127.0.0.1/8", "::1/128"],
                "linklocal" => &["169.254.0.0/16", "fe80::/10"],
                "uniquelocal" => &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"],
                _ => &[],
            };
            if named.is_empty() {
                let network = proxy_network(item)
                    .filter(|net| net.prefix_len() != 0)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "Invalid TRUSTED_PROXY entry.")
                    })?;
                networks.push(network);
            } else {
                networks.extend(named.iter().map(|cidr| cidr.parse::<IpNet>().unwrap()));
            }
        }
        Ok(Self(networks))
    }

    fn trusts(&self, addr: &str) -> bool {
        let Ok(addr) = addr.parse::<IpAddr>() else {
            return false;
        };
        let normalized = addr.to_canonical();
        self.0.iter().any(|net| match (net, normalized) {
            (IpNet::V6(_), IpAddr::V4(v4)) => net.contains(&IpAddr::V6(v4.to_ipv6_mapped())),
            _ => net.contains(&normalized),
        })
    }

    fn client(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> Client {
        let mut ip = peer
            .map(|p| p.ip().to_canonical().to_string())
            .unwrap_or_default();
        let secure = self.trusts(&ip)
            && headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .is_some_and(|v| v.trim() == "https");
        for value in headers
            .get_all("x-forwarded-for")
            .iter()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if let Ok(value) = value.to_str() {
                for hop in value.rsplit(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !self.trusts(&ip) {
                        break;
                    }
                    ip = hop.to_owned();
                }
            }
        }
        Client { ip, secure }
    }
}

fn proxy_network(item: &str) -> Option<IpNet> {
    if let Ok(network) = item.parse() {
        return Some(network);
    }
    if let Ok(ip) = item.parse::<IpAddr>() {
        return Some(ip.to_canonical().into());
    }
    let (ip, mask) = item.split_once('/')?;
    Ipv4Net::with_netmask(ip.parse::<Ipv4Addr>().ok()?, mask.parse::<Ipv4Addr>().ok()?)
        .ok()
        .map(IpNet::from)
}

#[derive(Clone)]
pub(crate) struct Client {
    pub ip: String,
    pub secure: bool,
}

pub(crate) async fn prepare(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let mut response = match prepare_request(state, request).await {
        Ok(req) => next.run(req).await,
        Err(error) => error.into_response(),
    };
    let headers = response.headers_mut();
    if api
        && headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
    }
    response
}

async fn prepare_request(state: AppState, req: Request) -> Result<Request> {
    let (mut parts, body) = req.into_parts();
    let is_json = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
    let (value, body) = if is_json {
        let bytes = to_bytes(body, 102_400)
            .await
            .map_err(|_| Error::new(StatusCode::PAYLOAD_TOO_LARGE, "request entity too large"))?;
        let value = if bytes.is_empty() {
            if parts.headers.contains_key(header::CONTENT_LENGTH)
                || parts.headers.contains_key(header::TRANSFER_ENCODING)
            {
                Value::Object(Default::default())
            } else {
                Value::Null
            }
        } else {
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            serde_json::from_slice(bytes)
                .ok()
                .filter(|v: &Value| v.is_array() || v.is_object())
                .ok_or_else(|| Error::bad("Invalid JSON body."))?
        };
        (value, Body::empty())
    } else {
        (Value::Null, body)
    };

    let token = read_cookie(&parts.headers)?;
    let user = if let Some(token) = token.clone().filter(|t| !t.is_empty()) {
        state.db(move |db| Ok(db.get_session_user(&token)?)).await?
    } else {
        None
    };
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let client = state.proxy.client(peer, &parts.headers);
    parts.extensions.insert(value);
    parts.extensions.insert(client);
    parts.extensions.insert(SessionUser {
        token,
        user: user.map(std::sync::Arc::new),
    });
    Ok(Request::from_parts(parts, body))
}

fn read_cookie(headers: &HeaderMap) -> Result<Option<String>> {
    for line in headers.get_all(header::COOKIE) {
        let line = line.to_str().map_err(|_| Error::internal())?;
        for (key, value) in line.split(';').filter_map(|part| part.split_once('=')) {
            if js_trim(key) != "parley_session" {
                continue;
            }
            let value = js_trim(value);
            for (i, byte) in value.bytes().enumerate() {
                if byte == b'%'
                    && !value
                        .as_bytes()
                        .get(i + 1..i + 3)
                        .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
                {
                    return Err(Error::internal());
                }
            }
            return percent_decode_str(value)
                .decode_utf8()
                .map(|s| Some(s.into_owned()))
                .map_err(|_| Error::internal());
        }
    }
    Ok(None)
}

pub(crate) async fn same_origin(req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && let Some(origin) = req.headers().get(header::ORIGIN).filter(|v| !v.is_empty())
    {
        let Some(url) = origin
            .to_str()
            .ok()
            .and_then(|value| url::Url::parse(value).ok())
        else {
            return Error::new(StatusCode::FORBIDDEN, "Bad Origin.").into_response();
        };
        let mut host = url.host_str().unwrap_or_default().to_owned();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        if req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            != Some(host.as_str())
        {
            return Error::new(StatusCode::FORBIDDEN, "Cross-origin request refused.")
                .into_response();
        }
    }
    next.run(req).await
}

pub(crate) fn js_string(value: &Value) -> String {
    if value.is_null() {
        String::new()
    } else {
        stringify(value)
    }
}

pub(crate) fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => u8::from(*value).into(),
        Value::Number(value) => value.as_f64().unwrap_or(f64::NAN),
        Value::String(value) => parse_number(value),
        Value::Array(_) => parse_number(&stringify(value)),
        Value::Object(_) => f64::NAN,
    }
}

fn parse_number(input: &str) -> f64 {
    let input = js_trim(input);
    let radix = match input.as_bytes() {
        [b'0', b'x' | b'X', ..] => 16,
        [b'0', b'o' | b'O', ..] => 8,
        [b'0', b'b' | b'B', ..] => 2,
        _ => {
            return match input {
                "" => 0.0,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ if input.bytes().all(|c| {
                    c.is_ascii_digit() || matches!(c, b'.' | b'+' | b'-' | b'e' | b'E')
                }) =>
                {
                    input.parse().unwrap_or(f64::NAN)
                }
                _ => f64::NAN,
            };
        }
    };
    let digits = &input[2..];
    if digits.is_empty() {
        return f64::NAN;
    }
    digits.chars().fold(0.0, |n, ch| {
        n * f64::from(radix) + ch.to_digit(radix).map_or(f64::NAN, f64::from)
    })
}

pub(crate) fn integer_id(id: f64) -> Option<i64> {
    if id.fract() == 0.0 && id >= i64::MIN as f64 && id < -(i64::MIN as f64) {
        Some(id as i64)
    } else {
        None
    }
}

pub(crate) fn path_id(path: &str) -> Option<i64> {
    integer_id(parse_number(path))
}

pub(crate) fn query(raw: Option<&str>, key: &str) -> Value {
    let mut values = url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .filter_map(|(k, value)| (k == key).then(|| Value::String(value.into_owned())));
    match (values.next(), values.next()) {
        (Some(first), Some(second)) => {
            Value::Array([first, second].into_iter().chain(values).collect())
        }
        (Some(first), None) => first,
        _ => Value::Null,
    }
}
