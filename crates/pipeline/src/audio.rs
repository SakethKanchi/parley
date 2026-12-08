use std::{io, path::Path};

use pcm_track::{BITS_PER_SAMPLE, BLOCK_ALIGN, BYTE_RATE, CHANNELS, SAMPLE_RATE, duration_ms};
use tokio::{fs, io::AsyncWriteExt};

pub fn wav_header(data_length: u64) -> io::Result<[u8; 44]> {
    let size = u32::try_from(data_length)
        .ok()
        .and_then(|length| length.checked_add(36))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "PCM exceeds RIFF size limit")
        })?;
    let mut header = [0; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&size.to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&CHANNELS.to_le_bytes());
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&BYTE_RATE.to_le_bytes());
    header[32..34].copy_from_slice(&BLOCK_ALIGN.to_le_bytes());
    header[34..36].copy_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&(size - 36).to_le_bytes());
    Ok(header)
}

pub async fn pcm_duration_ms(pcm: &Path) -> io::Result<f64> {
    Ok(duration_ms(fs::metadata(pcm).await?.len()))
}

pub async fn convert_pcm_to_wav<'a>(pcm: &Path, wav: &'a Path) -> io::Result<&'a Path> {
    let mut input = fs::File::open(pcm).await?;
    let header = wav_header(input.metadata().await?.len())?;
    let mut output = fs::File::create(wav).await?;
    output.write_all(&header).await?;
    tokio::io::copy(&mut input, &mut output).await?;
    output.flush().await?;
    Ok(wav)
}
