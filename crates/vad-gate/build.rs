//! Fetches CAM++ (3D-Speaker "zh_en common advanced": 200k speakers, 16 kHz;
//! sherpa-onnx's ONNX export) into the shared models dir at build time. It
//! told the user from nearby real voices better than the VoxCeleb CAM++,
//! ERes2Net(v2) and WeSpeaker ResNets (EER 5 % on 1.5 s windows vs 9–17 %).
fn main() {
    vesper_build::provide(&[vesper_build::Model {
        file: "campplus-zh-en-advanced.onnx",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx",
        size: 28_281_164,
        sha256: Some("aa3cfc16963a10586a9393f5035d6d6b57e98d358b347f80c2a30bf4f00ceba2"),
    }]);
}
