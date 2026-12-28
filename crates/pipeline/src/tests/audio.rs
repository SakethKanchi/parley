use std::fs;

use crate::{convert_pcm_to_wav, wav_header};

use super::TestDir;

#[test]
fn wav_header_builds_a_valid_44_byte_riff_wave_header_for_16k_mono_s16() {
    let header = wav_header(1000).unwrap();
    let read_u32 = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
    let read_u16 = |offset| u16::from_le_bytes(header[offset..offset + 2].try_into().unwrap());
    assert_eq!(header.len(), 44);
    assert_eq!(&header[0..4], b"RIFF");
    assert_eq!(read_u32(4), 1036);
    assert_eq!(&header[8..12], b"WAVE");
    assert_eq!(&header[12..16], b"fmt ");
    assert_eq!(read_u32(16), 16);
    assert_eq!(read_u16(20), 1);
    assert_eq!(read_u16(22), 1);
    assert_eq!(read_u32(24), 16000);
    assert_eq!(read_u32(28), 32000);
    assert_eq!(read_u16(32), 2);
    assert_eq!(read_u16(34), 16);
    assert_eq!(&header[36..40], b"data");
    assert_eq!(read_u32(40), 1000);
    assert!(wav_header(u32::MAX.into()).is_err());
}

#[tokio::test]
async fn convert_pcm_to_wav_writes_a_header_and_raw_pcm_bytes_to_wav_path() {
    let dir = TestDir::new();
    let input = dir.path().join("in.pcm");
    let output = dir.path().join("out.wav");
    let pcm: Vec<u8> = (0..200).collect();
    fs::write(&input, &pcm).unwrap();
    assert_eq!(convert_pcm_to_wav(&input, &output).await.unwrap(), output);
    let wav = fs::read(output).unwrap();
    assert_eq!(wav.len(), 44 + pcm.len());
    assert_eq!(wav[..44], wav_header(pcm.len() as u64).unwrap());
    assert_eq!(wav[44..], pcm);
}

#[tokio::test]
async fn convert_pcm_to_wav_streams_a_large_pcm_correctly_header_length_and_bytes() {
    let dir = TestDir::new();
    let input = dir.path().join("big.pcm");
    let output = dir.path().join("big.wav");
    let pcm = vec![0xab; 5 * 1024 * 1024];
    fs::write(&input, &pcm).unwrap();
    convert_pcm_to_wav(&input, &output).await.unwrap();
    let wav = fs::read(output).unwrap();
    assert_eq!(wav.len(), 44 + pcm.len());
    assert_eq!(wav[..44], wav_header(pcm.len() as u64).unwrap());
    assert_eq!(
        u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize,
        pcm.len()
    );
    assert_eq!(wav[44..], pcm);
}

#[tokio::test]
async fn convert_pcm_to_wav_handles_an_empty_pcm_silent_track() {
    let dir = TestDir::new();
    let input = dir.path().join("empty.pcm");
    let output = dir.path().join("empty.wav");
    fs::write(&input, []).unwrap();
    convert_pcm_to_wav(&input, &output).await.unwrap();
    let wav = fs::read(output).unwrap();
    assert_eq!(wav.len(), 44);
    assert_eq!(wav[40..44], [0; 4]);
}
