# Speech clips

The `feeder*-seg*.ogg` files are built from LibriSpeech dev-clean utterances (speaker 1272), taken from the
`hf-internal-testing/librispeech_asr_dummy` dataset on Hugging Face.

LibriSpeech: Vassil Panayotov, Guoguo Chen, Daniel Povey, Sanjeev Khudanpur, "LibriSpeech: an ASR corpus based on
public domain audio books", ICASSP 2015. Licensed CC BY 4.0 (https://www.openslr.org/12/).

Each segment joins several utterances with 0.4 s of silence between them, encoded as stereo 48 kHz Ogg Opus at
32 kbps. `references.json` holds each segment's reference transcript and the source utterance ids.
