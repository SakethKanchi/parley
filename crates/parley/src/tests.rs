use std::fs;

use serde_json::json;
use store::config::set_guild_config;

use super::*;

pub(crate) fn fixture_dir(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/parley")
        .join(format!("{}-{label}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn second_instance_is_refused_until_the_first_lock_is_dropped() {
    let dir = fixture_dir("lock");
    let first = lock_data_dir(&dir).unwrap();
    assert_eq!(
        lock_data_dir(&dir).unwrap_err().to_string(),
        "Another Parley bot is running on this data directory."
    );
    drop(first);
    assert!(lock_data_dir(&dir).is_ok());
}

#[test]
fn sidecar_boot_requires_management_no_idle_timer_and_a_sidecar_guild() {
    let store = Store::open(":memory:").unwrap();
    assert!(!should_start_sidecar(false, 0.0, &store));
    assert!(!should_start_sidecar(true, 600.0, &store));
    assert!(!should_start_sidecar(true, -1.0, &store));
    assert!(should_start_sidecar(true, 0.0, &store));
    assert!(should_start_sidecar(true, f64::NAN, &store));

    let patch = json!({"sttProvider": "openai"});
    set_guild_config(&store, "cloud", patch.as_object().unwrap()).unwrap();
    assert!(!should_start_sidecar(true, 0.0, &store));
    let patch = json!({"sttProvider": null});
    set_guild_config(&store, "default", patch.as_object().unwrap()).unwrap();
    assert!(should_start_sidecar(true, 0.0, &store));
    let patch = json!({"sttProvider": "sidecar"});
    set_guild_config(&store, "local", patch.as_object().unwrap()).unwrap();
    assert!(should_start_sidecar(true, 0.0, &store));
}
