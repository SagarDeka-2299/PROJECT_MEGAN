//! Hard-coded voice presets per TTS provider.
//!
//! Single source of truth for the `Screen::VoicePicker` list and for the
//! `screens::fields_for` voice row.

use crate::tui::app::ConfigSection;

#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// Identifier sent to the provider (`voice_id`, model name, etc.).
    pub id: &'static str,
    /// Human-readable name shown in the picker.
    pub display: &'static str,
}

pub const CUSTOM_SENTINEL: &str = "custom";

/// All presets for a provider, in display order. First entry is the default.
pub fn presets(section: ConfigSection, backend: &str) -> &'static [Preset] {
    match (section, backend) {
        (ConfigSection::Tts, "deepgram") => &DEEPGRAM_VOICES,
        (ConfigSection::Tts, "elevenlabs") => &ELEVENLABS_VOICES,
        (ConfigSection::Tts, "supertonic") => &SUPERTONIC_VOICES,
        (ConfigSection::Tts, "kokoro") => &KOKORO_VOICES,
        _ => &[],
    }
}

/// True iff the provider exposes the `custom…` row at the bottom of the
/// picker (user-supplied voice example).
pub fn supports_custom(section: ConfigSection, backend: &str) -> bool {
    matches!(
        (section, backend),
        (ConfigSection::Tts, "elevenlabs") | (ConfigSection::Tts, "supertonic")
    )
}

/// Default preset id for a (section, backend). Empty string if the provider
/// has no preset list.
pub fn default_preset(section: ConfigSection, backend: &str) -> &'static str {
    presets(section, backend).first().map(|p| p.id).unwrap_or("")
}

/// Resolve a stored `voice` id to its display label. Falls back to the id
/// itself when the catalog doesn't know it (e.g. user-typed `voice_id`).
pub fn display_for(section: ConfigSection, backend: &str, id: &str) -> String {
    if id == CUSTOM_SENTINEL {
        return "custom…".into();
    }
    for p in presets(section, backend) {
        if p.id == id {
            return p.display.to_string();
        }
    }
    id.to_string()
}

// ── Deepgram Aura (12 voices, English) ──────────────────────────────────────
const DEEPGRAM_VOICES: [Preset; 12] = [
    Preset { id: "aura-asteria-en", display: "Asteria (female, calm)" },
    Preset { id: "aura-luna-en",    display: "Luna (female, friendly)" },
    Preset { id: "aura-stella-en",  display: "Stella (female, warm)" },
    Preset { id: "aura-athena-en",  display: "Athena (female, smooth)" },
    Preset { id: "aura-hera-en",    display: "Hera (female, mature)" },
    Preset { id: "aura-orion-en",   display: "Orion (male, deep)" },
    Preset { id: "aura-arcas-en",   display: "Arcas (male, neutral)" },
    Preset { id: "aura-perseus-en", display: "Perseus (male, confident)" },
    Preset { id: "aura-angus-en",   display: "Angus (male, Irish)" },
    Preset { id: "aura-orpheus-en", display: "Orpheus (male, expressive)" },
    Preset { id: "aura-helios-en",  display: "Helios (male, British)" },
    Preset { id: "aura-zeus-en",    display: "Zeus (male, authoritative)" },
];

// ── ElevenLabs (9 well-known presets — IDs from elevenlabs.io/voice-lab) ────
const ELEVENLABS_VOICES: [Preset; 9] = [
    Preset { id: "21m00Tcm4TlvDq8ikWAM", display: "Rachel (female, narration)" },
    Preset { id: "AZnzlk1XvdvUeBnXmlld", display: "Domi (female, strong)" },
    Preset { id: "EXAVITQu4vr4xnSDxMaL", display: "Bella (female, soft)" },
    Preset { id: "ErXwobaYiN019PkySvjV", display: "Antoni (male, warm)" },
    Preset { id: "MF3mGyEYCl7XYWbV9V6O", display: "Elli (female, emotional)" },
    Preset { id: "TxGEqnHWrfWFTfGW9XjX", display: "Josh (male, deep)" },
    Preset { id: "VR6AewLTigWG4xSOukaG", display: "Arnold (male, crisp)" },
    Preset { id: "pNInz6obpgDQGcFmaJgB", display: "Adam (male, narration)" },
    Preset { id: "yoZ06aMxZJJ28mfd3POQ", display: "Sam (male, energetic)" },
];

// ── Supertonic 3 (6 bundled presets) ────────────────────────────────────────
const SUPERTONIC_VOICES: [Preset; 6] = [
    Preset { id: "F1", display: "F1 (female 1, default)" },
    Preset { id: "F2", display: "F2 (female 2)" },
    Preset { id: "M1", display: "M1 (male 1)" },
    Preset { id: "M2", display: "M2 (male 2)" },
    Preset { id: "M3", display: "M3 (male 3)" },
    Preset { id: "M4", display: "M4 (male 4)" },
];

// ── Kokoro-82M (54 voices in voices-v1.0.bin) ───────────────────────────────
// Names hand-extracted from the upstream voices.json shipped with kokoro-onnx.
const KOKORO_VOICES: [Preset; 54] = [
    Preset { id: "af_heart",    display: "af_heart (American female, default)" },
    Preset { id: "af_alloy",    display: "af_alloy (American female)" },
    Preset { id: "af_aoede",    display: "af_aoede (American female)" },
    Preset { id: "af_bella",    display: "af_bella (American female)" },
    Preset { id: "af_jessica",  display: "af_jessica (American female)" },
    Preset { id: "af_kore",     display: "af_kore (American female)" },
    Preset { id: "af_nicole",   display: "af_nicole (American female)" },
    Preset { id: "af_nova",     display: "af_nova (American female)" },
    Preset { id: "af_river",    display: "af_river (American female)" },
    Preset { id: "af_sarah",    display: "af_sarah (American female)" },
    Preset { id: "af_sky",      display: "af_sky (American female)" },
    Preset { id: "am_adam",     display: "am_adam (American male)" },
    Preset { id: "am_echo",     display: "am_echo (American male)" },
    Preset { id: "am_eric",     display: "am_eric (American male)" },
    Preset { id: "am_fenrir",   display: "am_fenrir (American male)" },
    Preset { id: "am_liam",     display: "am_liam (American male)" },
    Preset { id: "am_michael",  display: "am_michael (American male)" },
    Preset { id: "am_onyx",     display: "am_onyx (American male)" },
    Preset { id: "am_puck",     display: "am_puck (American male)" },
    Preset { id: "am_santa",    display: "am_santa (American male)" },
    Preset { id: "bf_alice",    display: "bf_alice (British female)" },
    Preset { id: "bf_emma",     display: "bf_emma (British female)" },
    Preset { id: "bf_isabella", display: "bf_isabella (British female)" },
    Preset { id: "bf_lily",     display: "bf_lily (British female)" },
    Preset { id: "bm_daniel",   display: "bm_daniel (British male)" },
    Preset { id: "bm_fable",    display: "bm_fable (British male)" },
    Preset { id: "bm_george",   display: "bm_george (British male)" },
    Preset { id: "bm_lewis",    display: "bm_lewis (British male)" },
    Preset { id: "ef_dora",     display: "ef_dora (Spanish female)" },
    Preset { id: "em_alex",     display: "em_alex (Spanish male)" },
    Preset { id: "em_santa",    display: "em_santa (Spanish male)" },
    Preset { id: "ff_siwis",    display: "ff_siwis (French female)" },
    Preset { id: "hf_alpha",    display: "hf_alpha (Hindi female)" },
    Preset { id: "hf_beta",     display: "hf_beta (Hindi female)" },
    Preset { id: "hm_omega",    display: "hm_omega (Hindi male)" },
    Preset { id: "hm_psi",      display: "hm_psi (Hindi male)" },
    Preset { id: "if_sara",     display: "if_sara (Italian female)" },
    Preset { id: "im_nicola",   display: "im_nicola (Italian male)" },
    Preset { id: "jf_alpha",    display: "jf_alpha (Japanese female)" },
    Preset { id: "jf_gongitsune", display: "jf_gongitsune (Japanese female)" },
    Preset { id: "jf_nezumi",   display: "jf_nezumi (Japanese female)" },
    Preset { id: "jf_tebukuro", display: "jf_tebukuro (Japanese female)" },
    Preset { id: "jm_kumo",     display: "jm_kumo (Japanese male)" },
    Preset { id: "pf_dora",     display: "pf_dora (Portuguese female)" },
    Preset { id: "pm_alex",     display: "pm_alex (Portuguese male)" },
    Preset { id: "pm_santa",    display: "pm_santa (Portuguese male)" },
    Preset { id: "zf_xiaobei",  display: "zf_xiaobei (Mandarin female)" },
    Preset { id: "zf_xiaoni",   display: "zf_xiaoni (Mandarin female)" },
    Preset { id: "zf_xiaoxiao", display: "zf_xiaoxiao (Mandarin female)" },
    Preset { id: "zf_xiaoyi",   display: "zf_xiaoyi (Mandarin female)" },
    Preset { id: "zm_yunjian",  display: "zm_yunjian (Mandarin male)" },
    Preset { id: "zm_yunxi",    display: "zm_yunxi (Mandarin male)" },
    Preset { id: "zm_yunxia",   display: "zm_yunxia (Mandarin male)" },
    Preset { id: "zm_yunyang",  display: "zm_yunyang (Mandarin male)" },
];
