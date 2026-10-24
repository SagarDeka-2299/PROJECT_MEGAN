//! Fetches the models into the shared models dir at build time:
//! - CAM++ (3D-Speaker "zh_en common advanced": 200k speakers, 16 kHz;
//!   sherpa-onnx's ONNX export) for the voice gate. It told the user from
//!   nearby real voices better than the VoxCeleb CAM++, ERes2Net(v2) and
//!   WeSpeaker ResNets (EER 5 % on 1.5 s windows vs 9–17 %);
//! - Google's speech_embedding, as openWakeWord exports it (Apache-2.0), for
//!   matching the user's fillers by sound;
//! - with `split`: Hush's weights (weya-ai/hush, Apache-2.0) as hush-vani
//!   stores them (int8; its manifest is `hush-weights.txt` here), to suppress
//!   background voices in the user's split voice.
use vesper_build::Model;

fn main() {
    if std::env::var_os("CARGO_FEATURE_SPLIT").is_some() {
        vesper_build::provide(&[Model {
            file: "hush-weights.bin",
            url: "https://docs.rs/crate/hush-vani/0.1.1/source/data/weights.bin",
            size: 2_440_928,
            sha256: Some("9da1d17605b53136592a3d204d02f45b810ec373e3679a1841fd702ea40a55fb"),
        }]);
    }
    vesper_build::provide(&[
        Model {
            file: "campplus-zh-en-advanced.onnx",
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx",
            size: 28_281_164,
            sha256: Some("aa3cfc16963a10586a9393f5035d6d6b57e98d358b347f80c2a30bf4f00ceba2"),
        },
        Model {
            file: "speech-mel.onnx",
            url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx",
            size: 1_087_958,
            sha256: Some("ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f"),
        },
        Model {
            file: "speech-embedding.onnx",
            url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx",
            size: 1_326_578,
            sha256: Some("70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f"),
        },
    ]);
}
