//! The voices inside the speech model, by name.
//!
//! The model calls them `af_bella` or `bm_george`: language, sex, name. [`label`] says that in
//! words. All of them speak English; those made for another language do it with an accent.

/// Every voice of Kokoro v1.0, English ones first.
pub const CAST: [&str; 54] = [
    "af_alloy",
    "af_aoede",
    "af_bella",
    "af_heart",
    "af_jessica",
    "af_kore",
    "af_nicole",
    "af_nova",
    "af_river",
    "af_sarah",
    "af_sky",
    "am_adam",
    "am_echo",
    "am_eric",
    "am_fenrir",
    "am_liam",
    "am_michael",
    "am_onyx",
    "am_puck",
    "am_santa",
    "bf_alice",
    "bf_emma",
    "bf_isabella",
    "bf_lily",
    "bm_daniel",
    "bm_fable",
    "bm_george",
    "bm_lewis",
    "ef_dora",
    "em_alex",
    "em_santa",
    "ff_siwis",
    "hf_alpha",
    "hf_beta",
    "hm_omega",
    "hm_psi",
    "if_sara",
    "im_nicola",
    "jf_alpha",
    "jf_gongitsune",
    "jf_nezumi",
    "jf_tebukuro",
    "jm_kumo",
    "pf_dora",
    "pm_alex",
    "pm_santa",
    "zf_xiaobei",
    "zf_xiaoni",
    "zf_xiaoxiao",
    "zf_xiaoyi",
    "zm_yunjian",
    "zm_yunxi",
    "zm_yunxia",
    "zm_yunyang",
];

/// `af_bella` as "Bella (American woman)"; anything unexpected as it is.
#[must_use]
pub fn label(voice: &str) -> String {
    let Some((kind, name)) = voice.split_once('_') else {
        return voice.to_owned();
    };
    let mut letters = kind.chars();
    let from = match letters.next() {
        Some('a') => "American",
        Some('b') => "British",
        Some('e') => "Spanish",
        Some('f') => "French",
        Some('h') => "Hindi",
        Some('i') => "Italian",
        Some('j') => "Japanese",
        Some('p') => "Brazilian",
        Some('z') => "Chinese",
        _ => return voice.to_owned(),
    };
    let who = match (letters.next(), letters.next()) {
        (Some('f'), None) => "woman",
        (Some('m'), None) => "man",
        _ => return voice.to_owned(),
    };
    let mut name = name.chars();
    let name: String = name
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(name)
        .collect();
    format!("{name} ({from} {who})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_voice_has_a_label_of_its_own() {
        let mut labels: Vec<String> = CAST.iter().map(|voice| label(voice)).collect();
        assert!(labels.iter().all(|label| label.ends_with("man)")));
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), CAST.len());
        assert_eq!(label("af_bella"), "Bella (American woman)");
        assert_eq!(label("bm_george"), "George (British man)");
        for odd in ["", "bella", "xf_bella", "a_bella", "afx_bella"] {
            assert_eq!(label(odd), odd);
        }
    }
}
