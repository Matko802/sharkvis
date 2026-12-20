use crate::lyrics::{LyricLine, LyricWord};

pub(crate) const STATE_LIT: u8 = 0;
pub(crate) const STATE_UNLIT: u8 = 1;
pub(crate) const STATE_TRANSITION: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnimCell {
    pub state: u8,
    pub grow: f32,
    pub lift: f32,
    pub pulse: f32,
    pub glow: f32,
    pub active: f32,
    pub shift: f32,
    pub band: f32,
    pub heavy: bool,
    pub wobble: f32,
    pub nudge: f32,
    pub word_glow: f32,
}

impl Default for AnimCell {
    fn default() -> Self {
        AnimCell {
            state: STATE_LIT,
            grow: 0.0,
            lift: 0.0,
            pulse: 0.0,
            glow: 0.0,
            active: 0.0,
            shift: 0.0,
            band: 0.0,
            heavy: false,
            wobble: 0.0,
            nudge: 0.0,
            word_glow: 0.0,
        }
    }
}

impl AnimCell {
    pub(crate) fn with_state(state: u8) -> Self {
        AnimCell {
            state,
            ..AnimCell::default()
        }
    }
}

#[derive(Clone)]
struct AlignedSyllable {
    text: String,
    trailing_space: bool,
    start_time: f64,
    end_time: f64,
    start_offset: usize,
    end_offset: usize,
}

#[derive(Clone)]
struct ReconstructedWord {
    start_index: usize,
    end_index: usize,
    word_start_ms: i64,
    word_end_ms: i64,
    word_len: usize,
    syllables: Vec<usize>,
}

#[derive(Clone)]
struct ClusterMeta {
    start: usize,
    end: usize,
    line_idx: usize,
    x: f32,
    width: f32,
    is_heavy: bool,
    is_joining_script: bool,
    word_index: i32,
    word_start_ms: i64,
    word_end_ms: i64,
    intensity: f32,
    norm_x: f32,
    char_delay_ms: i64,
    char_shadow_intensity: f32,
    char_translate_y_peak: f32,
}

#[derive(Clone)]
struct VisualCluster {
    start: usize,
    end: usize,
    line_idx: usize,
    x: f32,
    width: f32,
    is_heavy: bool,
    word_start_ms: i64,
    word_end_ms: i64,
    intensity: f32,
    char_shadow_intensity: f32,
    norm_x: f32,
    char_delay_ms: i64,
    char_translate_y_peak: f32,
    syllable_index: i32,
    last_syllable_index: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WipeMode {
    Past,
    Unlit,
    Band,
}

#[derive(Clone, Copy)]
struct WipeResult {
    mode: WipeMode,
    band_start: f32,
    band_end: f32,
}

#[derive(Default, Clone, Copy)]
struct EmphasisSample {
    lift: f32,
    pulse: f32,
    glow: f32,
}

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn is_arabic(text: &str) -> bool {
    text.chars().any(|c| {
        let cp = c as u32;
        (0x0600..=0x06FF).contains(&cp)
            || (0x0750..=0x077F).contains(&cp)
            || (0x08A0..=0x08FF).contains(&cp)
            || (0xFB50..=0xFDFF).contains(&cp)
            || (0xFE70..=0xFEFF).contains(&cp)
    })
}

fn is_mark(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x07A6..=0x07B0
            | 0x07EB..=0x07F3
            | 0x0816..=0x0819
            | 0x081B..=0x0823
            | 0x0825..=0x0827
            | 0x0829..=0x082D
            | 0x0859..=0x085B
            | 0x08D3..=0x08E1
            | 0x08E3..=0x0902
            | 0x093A
            | 0x093C
            | 0x0941..=0x0948
            | 0x094D
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0981
            | 0x09BC
            | 0x09C1..=0x09C4
            | 0x09CD
            | 0x09E2..=0x09E3
            | 0x0A01..=0x0A02
            | 0x0A3C
            | 0x0A41..=0x0A42
            | 0x0A47..=0x0A48
            | 0x0A4B..=0x0A4D
            | 0x0A70..=0x0A71
            | 0x0A81..=0x0A82
            | 0x0ABC
            | 0x0AC1..=0x0AC5
            | 0x0AC7..=0x0AC8
            | 0x0ACD
            | 0x0AE2..=0x0AE3
            | 0x0B01
            | 0x0B3C
            | 0x0B3F
            | 0x0B41..=0x0B44
            | 0x0B4D
            | 0x0B56
            | 0x0B62..=0x0B63
            | 0x0B82
            | 0x0BC0
            | 0x0BCD
            | 0x0C00
            | 0x0C3E..=0x0C40
            | 0x0C46..=0x0C48
            | 0x0C4A..=0x0C4D
            | 0x0C55..=0x0C56
            | 0x0C62..=0x0C63
            | 0x0C81
            | 0x0CBC
            | 0x0CBF
            | 0x0CC6
            | 0x0CCC..=0x0CCD
            | 0x0CE2..=0x0CE3
            | 0x0D00..=0x0D01
            | 0x0D3B..=0x0D3C
            | 0x0D41..=0x0D44
            | 0x0D4D
            | 0x0D62..=0x0D63
            | 0x0DCA
            | 0x0DD2..=0x0DD4
            | 0x0DD6
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x0EB1
            | 0x0EB4..=0x0EBC
            | 0x0EC8..=0x0ECD
            | 0x0F18..=0x0F19
            | 0x0F35
            | 0x0F37
            | 0x0F39
            | 0x0F71..=0x0F7E
            | 0x0F80..=0x0F84
            | 0x0F86..=0x0F87
            | 0x0F8D..=0x0F97
            | 0x0F99..=0x0FBC
            | 0x0FC6
            | 0x102D..=0x1030
            | 0x1032..=0x1037
            | 0x1039..=0x103A
            | 0x103D..=0x103E
            | 0x1058..=0x1059
            | 0x105E..=0x1060
            | 0x1071..=0x1074
            | 0x1082
            | 0x1085..=0x1086
            | 0x108D
            | 0x109D
            | 0x135D..=0x135F
            | 0x1712..=0x1714
            | 0x1732..=0x1734
            | 0x1752..=0x1753
            | 0x1772..=0x1773
            | 0x17B4..=0x17B5
            | 0x17B7..=0x17BD
            | 0x17C6
            | 0x17C9..=0x17D3
            | 0x17DD
            | 0x180B..=0x180D
            | 0x1885..=0x1886
            | 0x18A9
            | 0x1920..=0x1922
            | 0x1927..=0x1928
            | 0x1932
            | 0x1939..=0x193B
            | 0x1A17..=0x1A18
            | 0x1A1B
            | 0x1A56
            | 0x1A58..=0x1A5E
            | 0x1A60
            | 0x1A62
            | 0x1A65..=0x1A6C
            | 0x1A73..=0x1A7C
            | 0x1A7F
            | 0x1AB0..=0x1ACE
            | 0x1B00..=0x1B03
            | 0x1B34
            | 0x1B36..=0x1B3A
            | 0x1B3C
            | 0x1B42
            | 0x1B6B..=0x1B73
            | 0x1B80..=0x1B81
            | 0x1BA2..=0x1BA5
            | 0x1BA8..=0x1BA9
            | 0x1BAB..=0x1BAD
            | 0x1BE6
            | 0x1BE8..=0x1BE9
            | 0x1BED
            | 0x1BEF..=0x1BF1
            | 0x1C2C..=0x1C33
            | 0x1C36..=0x1C37
            | 0x1CD0..=0x1CD2
            | 0x1CD4..=0x1CE0
            | 0x1CE2..=0x1CE8
            | 0x1CED
            | 0x1CF4
            | 0x1CF8..=0x1CF9
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20F0
            | 0x2CEF..=0x2CF1
            | 0x2D7F
            | 0x2DE0..=0x2DFF
            | 0x302A..=0x302D
            | 0x3099..=0x309A
            | 0xA66F
            | 0xA674..=0xA67D
            | 0xA69E..=0xA69F
            | 0xA6F0..=0xA6F1
            | 0xA802
            | 0xA806
            | 0xA80B
            | 0xA825..=0xA826
            | 0xA8C4..=0xA8C5
            | 0xA8E0..=0xA8F1
            | 0xA926..=0xA92D
            | 0xA947..=0xA951
            | 0xA980..=0xA982
            | 0xA9B3
            | 0xA9B6..=0xA9B9
            | 0xA9BC..=0xA9BD
            | 0xA9E5
            | 0xAA29..=0xAA2E
            | 0xAA31..=0xAA32
            | 0xAA35..=0xAA36
            | 0xAA43
            | 0xAA4C
            | 0xAA7C
            | 0xAAB0
            | 0xAAB2..=0xAAB4
            | 0xAAB7..=0xAAB8
            | 0xAABE..=0xAABF
            | 0xAAC1
            | 0xAAEC..=0xAAED
            | 0xAAF6
            | 0xABE5
            | 0xABE8
            | 0xABED
            | 0xFB1E
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x101FD
            | 0x102E0
            | 0x10376..=0x1037A
            | 0x10A01..=0x10A03
            | 0x10A05..=0x10A06
            | 0x10A0C..=0x10A0F
            | 0x10A38..=0x10A3A
            | 0x10A3F
            | 0x10AE5..=0x10AE6
            | 0x10D24..=0x10D27
            | 0x10EAB..=0x10EAC
            | 0x10F46..=0x10F50
            | 0x11001
            | 0x11038..=0x11046
            | 0x1107F..=0x11081
            | 0x110B3..=0x110B6
            | 0x110B9..=0x110BA
            | 0x11100..=0x11102
            | 0x11127..=0x1112B
            | 0x1112D..=0x11134
            | 0x11173
            | 0x11180..=0x11181
            | 0x111B6..=0x111BE
            | 0x111C9..=0x111CC
            | 0x1122F..=0x11231
            | 0x11234
            | 0x11236..=0x11237
            | 0x1123E
            | 0x112DF
            | 0x112E3..=0x112EA
            | 0x11300..=0x11301
            | 0x1133B..=0x1133C
            | 0x11340
            | 0x11366..=0x1136C
            | 0x11370..=0x11374
            | 0x11438..=0x1143F
            | 0x11442..=0x11444
            | 0x11446
            | 0x1145E
            | 0x114B3..=0x114B8
            | 0x114BA
            | 0x114BF..=0x114C0
            | 0x114C2..=0x114C3
            | 0x115B2..=0x115B5
            | 0x115BC..=0x115BD
            | 0x115BF..=0x115C0
            | 0x115DC..=0x115DD
            | 0x11633..=0x1163A
            | 0x1163D
            | 0x1163F..=0x11640
            | 0x116AB
            | 0x116AD
            | 0x116B0..=0x116B5
            | 0x116B7
            | 0x1171D..=0x1171F
            | 0x11722..=0x11725
            | 0x11727..=0x1172B
            | 0x1182F..=0x11837
            | 0x11839..=0x1183A
            | 0x1193B..=0x1193C
            | 0x1193E
            | 0x11943
            | 0x119D4..=0x119D7
            | 0x119DA..=0x119DB
            | 0x119E0
            | 0x11A01..=0x11A0A
            | 0x11A33..=0x11A38
            | 0x11A3B..=0x11A3E
            | 0x11A47
            | 0x11A51..=0x11A56
            | 0x11A59..=0x11A5B
            | 0x11A8A..=0x11A96
            | 0x11A98..=0x11A99
            | 0x11C30..=0x11C36
            | 0x11C38..=0x11C3D
            | 0x11C3F
            | 0x11C92..=0x11CA7
            | 0x11CAA..=0x11CB0
            | 0x11CB2..=0x11CB3
            | 0x11CB5..=0x11CB6
            | 0x11D31..=0x11D36
            | 0x11D3A
            | 0x11D3C..=0x11D3D
            | 0x11D3F..=0x11D45
            | 0x11D47
            | 0x11D90..=0x11D91
            | 0x11D95
            | 0x11D97
            | 0x11EF3..=0x11EF4
            | 0x16AF0..=0x16AF4
            | 0x16B30..=0x16B36
            | 0x16F4F
            | 0x16F8F..=0x16F92
            | 0x16FE4
            | 0x1BC9D..=0x1BC9E
            | 0x1D167..=0x1D169
            | 0x1D17B..=0x1D182
            | 0x1D185..=0x1D18B
            | 0x1D1AA..=0x1D1AD
            | 0x1D242..=0x1D244
            | 0x1DA00..=0x1DA36
            | 0x1DA3B..=0x1DA6C
            | 0x1DA75
            | 0x1DA84
            | 0x1DA9B..=0x1DA9F
            | 0x1DAA1..=0x1DAAF
            | 0x1E000..=0x1E006
            | 0x1E008..=0x1E018
            | 0x1E01B..=0x1E021
            | 0x1E023..=0x1E024
            | 0x1E026..=0x1E02A
            | 0x1E130..=0x1E136
            | 0x1E2EC..=0x1E2EF
            | 0x1E8D0..=0x1E8D6
            | 0x1E944..=0x1E94A
            | 0xE0100..=0xE01EF
    )
}

fn is_joining_script(text: &str) -> bool {
    is_arabic(text)
        || text
            .chars()
            .any(|c| is_mark(c) || c == '\u{200D}' || c == '\u{200C}')
}

fn is_rtl_text(text: &str) -> bool {
    text.chars().any(|c| {
        let cp = c as u32;
        (0x0590..=0x08FF).contains(&cp)
            || (0xFB1D..=0xFDFF).contains(&cp)
            || (0xFE70..=0xFEFF).contains(&cp)
    })
}

fn is_grapheme_attached(c: char) -> bool {
    is_mark(c)
        || matches!(
            c,
            '\u{200D}' | '\u{FE0F}' | '\u{FE0E}'
        )
}

fn is_emphasis_attached(c: char) -> bool {
    "!?.,;:~…‥。、！？".contains(c) || is_grapheme_attached(c)
}

fn is_need_split_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2EBEF
            | 0x30000..=0x323AF
            | 0xF900..=0xFAFF
            | 0x2F800..=0x2FA1F
            | 0x3005..=0x3007
            | 0x3021..=0x3029
            | 0x3038..=0x303B
            | 0x3041..=0x3096
            | 0x309D..=0x309F
            | 0x30A1..=0x30FA
            | 0x30FD..=0x30FF
            | 0x31F0..=0x31FF
            | 0x32D0..=0x32FE
            | 0x3300..=0x3357
            | 0xFF66..=0xFF9F
            | 0x1B000..=0x1B122
            | 0x1B132
            | 0x1B150..=0x1B152
            | 0x1B164..=0x1B167
            | 0x1F200
    )
}

fn is_punct_or_symbol(c: char) -> bool {
    if c.is_ascii_punctuation() {
        return true;
    }
    let cp = c as u32;
    matches!(
        cp,
        0x00A1..=0x00BF
            | 0x2000..=0x206F
            | 0x20A0..=0x20CF
            | 0x2100..=0x214F
            | 0x2190..=0x2BFF
            | 0x3001..=0x303F
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF0F
            | 0xFF1A..=0xFF20
            | 0xFF3B..=0xFF40
            | 0xFF5B..=0xFF65
            | 0x1F000..=0x1FAFF
    )
}

fn is_need_split_only(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let mut has_need_split = false;
    for c in text.chars() {
        if is_need_split_char(c) {
            has_need_split = true;
        } else if c != '\u{30FC}'
            && !c.is_whitespace()
            && !is_punct_or_symbol(c)
            && !is_grapheme_attached(c)
        {
            return false;
        }
    }
    has_need_split
}

fn count_graphemes(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut count = 0usize;
    let mut prev_zwj = false;
    for c in text.chars() {
        let attached = count > 0 && (prev_zwj || is_grapheme_attached(c));
        if !attached {
            count += 1;
        }
        prev_zwj = c == '\u{200D}';
    }
    count
}

fn chars_eq_ci(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn find_sub_ci(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() || needle.len() > haystack.len() {
        return None;
    }
    let last = haystack.len() - needle.len();
    for start in from..=last {
        if haystack[start..start + needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| chars_eq_ci(*a, *b))
        {
            return Some(start);
        }
    }
    None
}

fn align_syllables(words: &[LyricWord], main: &[char]) -> Vec<AlignedSyllable> {
    let mut stripped_main: Vec<char> = Vec::with_capacity(main.len());
    let mut stripped_to_original: Vec<usize> = Vec::with_capacity(main.len() + 1);
    for (i, &c) in main.iter().enumerate() {
        if !is_bidi_or_invisible(c) {
            stripped_main.push(c);
            stripped_to_original.push(i);
        }
    }
    stripped_to_original.push(main.len());

    let total_syl_len = words
        .iter()
        .map(|w| {
            w.text
                .chars()
                .filter(|c| !is_bidi_or_invisible(*c))
                .count()
        })
        .sum::<usize>()
        .max(1);
    let mut search_idx = 0usize;
    let mut out = Vec::with_capacity(words.len());
    for w in words {
        let syl_text: Vec<char> = w
            .text
            .chars()
            .filter(|c| !is_bidi_or_invisible(*c))
            .collect();
        let found = if syl_text.is_empty() {
            None
        } else {
            find_sub_ci(&stripped_main, &syl_text, search_idx)
        };
        let (si, ei) = if let Some(pos) = found {
            let si = stripped_to_original[pos];
            let end_pos = (pos + syl_text.len()).min(stripped_to_original.len() - 1);
            let ei = stripped_to_original[end_pos];
            search_idx = pos + syl_text.len();
            (si, ei)
        } else {
            let fallback = search_idx.min(stripped_main.len());
            let prop_len = ((syl_text.len() as f64 / total_syl_len as f64)
                * stripped_main.len() as f64)
                .floor() as usize;
            let prop_len = prop_len.max(1);
            let end_stripped = (fallback + prop_len).min(stripped_main.len());
            let si = stripped_to_original[fallback.min(stripped_to_original.len() - 1)];
            let ei = stripped_to_original[end_stripped.min(stripped_to_original.len() - 1)];
            search_idx = end_stripped;
            (si, ei)
        };
        out.push(AlignedSyllable {
            text: w.text.clone(),
            trailing_space: w.trailing_space,
            start_time: w.t,
            end_time: w.end,
            start_offset: si,
            end_offset: ei,
        });
    }
    out
}

fn reconstruct_words(aligned: &[AlignedSyllable], main: &[char]) -> Vec<ReconstructedWord> {
    let mut result = Vec::new();
    let mut idx = 0usize;
    while idx < aligned.len() {
        let mut group = vec![idx];
        idx += 1;
        while idx < aligned.len() {
            let prev = &aligned[*group.last().unwrap()];
            let next = &aligned[idx];
            let gap_start = prev.end_offset.min(main.len());
            let gap_end = next.start_offset.min(main.len());
            let gap_space = gap_end > gap_start
                && main[gap_start..gap_end]
                    .iter()
                    .any(|c| c.is_whitespace());
            let has_space = prev.trailing_space
                || prev.text.chars().last().is_some_and(|c| c.is_whitespace())
                || next.text.chars().next().is_some_and(|c| c.is_whitespace())
                || gap_space;
            if has_space {
                break;
            }
            group.push(idx);
            idx += 1;
        }
        let first = &aligned[group[0]];
        let last = &aligned[*group.last().unwrap()];
        let word_start_ms = (first.start_time * 1000.0).round() as i64;
        let word_end_ms = (last.end_time * 1000.0).round() as i64;
        let word_len: usize = group
            .iter()
            .map(|si| aligned[*si].text.chars().count())
            .sum();
        result.push(ReconstructedWord {
            start_index: first.start_offset,
            end_index: last.end_offset,
            word_start_ms,
            word_end_ms,
            word_len,
            syllables: group,
        });
    }
    result
}

fn build_initial_metas(main: &[char]) -> Vec<ClusterMeta> {
    let mut metas = Vec::with_capacity(main.len());
    for (i, &c) in main.iter().enumerate() {
        if c == '\n' {
            continue;
        }
        metas.push(ClusterMeta {
            start: i,
            end: i + 1,
            line_idx: 0,
            x: i as f32,
            width: 1.0,
            is_heavy: false,
            is_joining_script: false,
            word_index: -1,
            word_start_ms: 0,
            word_end_ms: 0,
            intensity: 0.0,
            norm_x: 0.0,
            char_delay_ms: 0,
            char_shadow_intensity: 0.0,
            char_translate_y_peak: 0.0,
        });
    }
    metas
}

fn metas_in_range(metas: &[ClusterMeta], start_idx: usize, end_idx: usize) -> Vec<usize> {
    metas
        .iter()
        .enumerate()
        .filter(|(_, m)| m.start >= start_idx && m.start < end_idx)
        .map(|(i, _)| i)
        .collect()
}

fn mark_heavy_metas(
    metas: &mut [ClusterMeta],
    aligned: &[AlignedSyllable],
    reconstructed: &[ReconstructedWord],
    main: &[char],
) {
    for (word_idx, word) in reconstructed.iter().enumerate() {
        if word.word_len == 0 {
            continue;
        }
        let word_text: String = word
            .syllables
            .iter()
            .map(|&si| aligned[si].text.clone())
            .collect();
        let is_joining = is_joining_script(&word_text);
        let trimmed_word_text = word_text.trim();
        let word_duration_ms = (word.word_end_ms - word.word_start_ms) as f32;
        let gate_duration_ms: i64 = word
            .syllables
            .iter()
            .map(|&si| {
                ((aligned[si].end_time - aligned[si].start_time) * 1000.0) as i64
            })
            .sum();
        let is_group_growable = !is_rtl_text(&word_text)
            && !is_need_split_only(&word_text)
            && !trimmed_word_text.is_empty()
            && count_graphemes(trimmed_word_text) <= 7
            && gate_duration_ms >= 1000;

        let meta_idxs = metas_in_range(metas, word.start_index, word.end_index);
        let mut char_groups: Vec<Vec<usize>> = Vec::new();
        if is_group_growable {
            for mi in meta_idxs.iter().copied() {
                let ch = main.get(metas[mi].start).copied().unwrap_or(' ');
                if ch.is_whitespace() {
                    continue;
                }
                if !char_groups.is_empty() && is_emphasis_attached(ch) {
                    char_groups.last_mut().unwrap().push(mi);
                } else {
                    char_groups.push(vec![mi]);
                }
            }
        }
        let num_chars = char_groups.len();
        if is_group_growable && num_chars > 0 {
            let e = (word_duration_ms / 1000.0).max(0.001);
            let delay_sec = (e / num_chars as f32 * 0.4).min(0.4);
            let hold_ms = 2.0 * e / num_chars as f32 * 1000.0;
            let amplitude = (e - 1.0).clamp(0.0, 1.0);
            let glow_max = 0.45 * ((e - 1.0) / 0.5).clamp(0.0, 1.0);
            let half = ((num_chars as f32 - 1.0) / 2.0).max(1.0);
            for (char_idx, group) in char_groups.iter().enumerate() {
                let delay_ms = ((char_idx + 1) as f32 * delay_sec * 1000.0) as i64;
                let norm_x = (char_idx as f32 - (num_chars as f32 - 1.0) / 2.0) / half;
                for &mi in group {
                    let m = &mut metas[mi];
                    m.is_heavy = true;
                    m.is_joining_script = is_joining;
                    m.word_index = word_idx as i32;
                    m.word_start_ms = word.word_start_ms;
                    m.word_end_ms = word.word_end_ms;
                    m.intensity = amplitude;
                    m.char_shadow_intensity = glow_max;
                    m.char_delay_ms = delay_ms;
                    m.char_translate_y_peak = hold_ms;
                    m.norm_x = norm_x;
                }
            }
        } else if is_joining {
            for mi in meta_idxs {
                let ch = main.get(metas[mi].start).copied().unwrap_or(' ');
                if !ch.is_whitespace() {
                    let m = &mut metas[mi];
                    m.is_joining_script = true;
                    m.word_index = word_idx as i32;
                    m.word_start_ms = word.word_start_ms;
                    m.word_end_ms = word.word_end_ms;
                }
            }
        }
    }
}

fn syl_index_for(
    aligned: &[AlignedSyllable],
    pointer: &mut usize,
    start: usize,
    end: usize,
) -> i32 {
    while *pointer < aligned.len() && aligned[*pointer].end_offset <= start {
        *pointer += 1;
    }
    let Some(s) = aligned.get(*pointer) else {
        return -1;
    };
    if start >= s.start_offset && end <= s.end_offset {
        *pointer as i32
    } else {
        -1
    }
}

fn build_visual_clusters(metas: &[ClusterMeta], aligned: &[AlignedSyllable]) -> Vec<VisualCluster> {
    let mut list = Vec::new();
    let mut syl_pointer = 0usize;
    let mut idx = 0usize;
    while idx < metas.len() {
        let m = metas[idx].clone();
        if m.is_heavy && !m.is_joining_script {
            let si = syl_index_for(aligned, &mut syl_pointer, m.start, m.end);
            list.push(VisualCluster {
                start: m.start,
                end: m.end,
                line_idx: m.line_idx,
                x: m.x,
                width: m.width,
                is_heavy: true,
                word_start_ms: m.word_start_ms,
                word_end_ms: m.word_end_ms,
                intensity: m.intensity,
                char_shadow_intensity: m.char_shadow_intensity,
                norm_x: m.norm_x,
                char_delay_ms: m.char_delay_ms,
                char_translate_y_peak: m.char_translate_y_peak,
                syllable_index: si,
                last_syllable_index: si,
            });
            idx += 1;
        } else if m.is_heavy && m.is_joining_script {
            let first_syl_idx = syl_index_for(aligned, &mut syl_pointer, m.start, m.end);
            let mut j = idx;
            while j + 1 < metas.len() {
                let next = &metas[j + 1];
                let same_word = if m.word_index != -1 {
                    next.word_index == m.word_index
                } else {
                    next.word_start_ms == m.word_start_ms && next.word_end_ms == m.word_end_ms
                };
                if next.is_heavy
                    && next.is_joining_script
                    && next.line_idx == m.line_idx
                    && same_word
                {
                    j += 1;
                } else {
                    break;
                }
            }
            let last = metas[j].clone();
            let run_left = metas[idx..=j]
                .iter()
                .map(|x| x.x)
                .fold(f32::INFINITY, f32::min);
            let run_right = metas[idx..=j]
                .iter()
                .map(|x| x.x + x.width)
                .fold(f32::NEG_INFINITY, f32::max);
            let last_syl_idx = if j > idx {
                let s = syl_index_for(aligned, &mut syl_pointer, last.start, last.end);
                if s != -1 { s } else { first_syl_idx }
            } else {
                first_syl_idx
            };
            list.push(VisualCluster {
                start: m.start,
                end: last.end,
                line_idx: m.line_idx,
                x: run_left,
                width: run_right - run_left,
                is_heavy: true,
                word_start_ms: m.word_start_ms,
                word_end_ms: m.word_end_ms,
                intensity: m.intensity,
                char_shadow_intensity: m.char_shadow_intensity,
                norm_x: m.norm_x,
                char_delay_ms: 0,
                char_translate_y_peak: m.char_translate_y_peak,
                syllable_index: first_syl_idx,
                last_syllable_index: last_syl_idx,
            });
            idx = j + 1;
        } else {
            let run_syl_idx = syl_index_for(aligned, &mut syl_pointer, m.start, m.end);
            let mut j = idx;
            let is_joining_word_run = m.is_joining_script && m.word_index != -1;
            if is_joining_word_run {
                while j + 1 < metas.len() {
                    let next = &metas[j + 1];
                    if !next.is_heavy
                        && next.line_idx == m.line_idx
                        && next.is_joining_script
                        && next.word_index == m.word_index
                    {
                        j += 1;
                    } else {
                        break;
                    }
                }
            } else {
                while j + 1 < metas.len() {
                    let next = &metas[j + 1];
                    if !next.is_heavy
                        && next.line_idx == m.line_idx
                        && !next.is_joining_script
                        && syl_index_for(aligned, &mut syl_pointer, next.start, next.end)
                            == run_syl_idx
                    {
                        j += 1;
                    } else {
                        break;
                    }
                }
            }
            let last = metas[j].clone();
            let run_left = metas[idx..=j]
                .iter()
                .map(|x| x.x)
                .fold(f32::INFINITY, f32::min);
            let run_right = metas[idx..=j]
                .iter()
                .map(|x| x.x + x.width)
                .fold(f32::NEG_INFINITY, f32::max);
            let last_syl_idx = if is_joining_word_run && j > idx {
                let s = syl_index_for(aligned, &mut syl_pointer, last.start, last.end);
                if s != -1 { s } else { run_syl_idx }
            } else {
                run_syl_idx
            };
            list.push(VisualCluster {
                start: m.start,
                end: last.end,
                line_idx: m.line_idx,
                x: run_left,
                width: run_right - run_left,
                is_heavy: false,
                word_start_ms: 0,
                word_end_ms: 0,
                intensity: 0.0,
                char_shadow_intensity: 0.0,
                norm_x: 0.0,
                char_delay_ms: 0,
                char_translate_y_peak: 0.0,
                syllable_index: run_syl_idx,
                last_syllable_index: last_syl_idx,
            });
            idx = j + 1;
        }
    }
    list
}

fn build_syllable_bounds(
    aligned: &[AlignedSyllable],
    line_len: usize,
) -> (Vec<f32>, Vec<f32>) {
    let n = aligned.len();
    let mut start_x = vec![0.0f32; n];
    let mut end_x = vec![0.0f32; n];
    let gx = |offset: i64| -> f32 {
        if offset < 0 {
            0.0
        } else {
            offset.clamp(0, line_len as i64) as f32
        }
    };
    for i in 0..n {
        let current = &aligned[i];
        let start_off = if i > 0 {
            aligned[i - 1].end_offset as i64
        } else {
            current.start_offset as i64
        };
        let s_x = gx(start_off);
        let e_x = gx(current.end_offset as i64);
        start_x[i] = s_x.min(e_x);
        end_x[i] = s_x.max(e_x);
    }
    (start_x, end_x)
}

fn active_syllable_index(aligned: &[AlignedSyllable], pos_ms: i64) -> i32 {
    let mut lo: isize = 0;
    let mut hi: isize = aligned.len() as isize - 1;
    let mut ans: i32 = -1;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let ss = (aligned[mid as usize].start_time * 1000.0) as i64;
        if ss <= pos_ms {
            ans = mid as i32;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    ans
}

fn syllable_wipe_position(
    pos_ms: i64,
    start_ms: i64,
    end_ms: i64,
    start_x: f32,
    end_x: f32,
) -> f32 {
    let duration_ms = (end_ms - start_ms).max(1);
    let progress =
        (pos_ms - start_ms).clamp(0, duration_ms) as f32 / duration_ms as f32;
    start_x + (end_x - start_x) * progress
}

fn emphasis_response_sec(c: &VisualCluster) -> f32 {
    ((c.word_end_ms - c.word_start_ms) as f32 / 1000.0).clamp(0.001, 3.0)
}

fn emphasis_span_ms(c: &VisualCluster) -> f32 {
    (c.char_translate_y_peak + emphasis_response_sec(c) * 2000.0).max(1.0)
}

fn emphasis_spring(t_sec: f32, response_sec: f32) -> f32 {
    if t_sec <= 0.0 {
        return 0.0;
    }
    let i = 2.0 * std::f32::consts::PI * t_sec / response_sec.max(0.001);
    1.0 - (1.0 + i) * (-i).exp()
}

fn emphasis_glow_opacity(fraction: f32) -> f32 {
    if fraction <= 0.0 || fraction >= 1.0 {
        0.0
    } else if fraction < 0.15 {
        0.8 * fraction / 0.15
    } else if fraction < 0.30 {
        0.8 + 0.2 * (fraction - 0.15) / 0.15
    } else if fraction < 0.60 {
        1.0 - 0.7 * (fraction - 0.30) / 0.30
    } else {
        0.3 * (1.0 - fraction) / 0.40
    }
}

fn emphasis_frame(c: &VisualCluster, frame: i32, out: &mut EmphasisSample) {
    if frame >= 60 {
        out.lift = 1.0;
        out.pulse = 0.0;
        return;
    }
    let response = emphasis_response_sec(c);
    let hold = c.char_translate_y_peak / 1000.0;
    let t = emphasis_span_ms(c) / 1000.0 * frame as f32 / 60.0;
    let sp = emphasis_spring(t, response);
    out.lift = sp;
    out.pulse = sp * (1.0 - emphasis_spring(t - hold, response));
}

fn build_emphasis_table(c: &VisualCluster) -> Vec<f32> {
    let mut table = vec![0.0f32; 61 * 2];
    let mut tmp = EmphasisSample::default();
    for frame in 0..61 {
        emphasis_frame(c, frame, &mut tmp);
        table[frame as usize * 2] = tmp.lift;
        table[frame as usize * 2 + 1] = tmp.pulse;
    }
    table
}

fn sample_emphasis(table: &[f32], fraction: f32, out: &mut EmphasisSample) {
    out.glow = emphasis_glow_opacity(fraction);
    if fraction <= 0.0 {
        out.lift = 0.0;
        out.pulse = 0.0;
        return;
    }
    if fraction >= 1.0 {
        out.lift = 1.0;
        out.pulse = 0.0;
        return;
    }
    let pos = fraction * 60.0;
    let i0 = pos as i32;
    let i0 = i0.clamp(0, 59) as usize;
    let f = pos - (i0 as f32);
    let a = i0 * 2;
    let b = a + 2;
    out.lift = table[a] + (table[b] - table[a]) * f;
    out.pulse = table[a + 1] + (table[b + 1] - table[a + 1]) * f;
}

fn grow_fraction(c: &VisualCluster, pos_ms: i64) -> f32 {
    if !c.is_heavy || pos_ms < c.word_start_ms {
        return 0.0;
    }
    let elapsed = pos_ms - c.word_start_ms - c.char_delay_ms;
    if elapsed < 0 {
        return 0.0;
    }
    let span_ms = emphasis_span_ms(c);
    (elapsed as f32 / span_ms).clamp(0.0, 1.0)
}

fn expressive_impact_base(word: &ReconstructedWord) -> f32 {
    let duration_ms = (word.word_end_ms - word.word_start_ms).max(0) as f32;
    let word_len = word.word_len.max(1) as f32;
    let impact_ratio = duration_ms / word_len;
    (((impact_ratio - 100.0) / 250.0).clamp(0.0, 1.0) * 0.6
        + ((duration_ms - 300.0) / 1500.0).clamp(0.0, 1.0) * 0.4)
        .clamp(0.0, 1.0)
}

fn expressive_wobble(start_ms: i64, pos_ms: i64) -> f32 {
    let elapsed = (pos_ms - start_ms) as f32;
    if !(0.0..=750.0).contains(&elapsed) {
        0.0
    } else if elapsed < 125.0 {
        elapsed / 125.0
    } else {
        (1.0 - (elapsed - 125.0) / 625.0).max(0.0)
    }
}

fn expressive_glyph_progress(factor: f32, char_index: usize, char_count: usize) -> f32 {
    let count = char_count.max(1) as f32;
    let index = char_index as f32;
    ((factor - index / count) * count).clamp(0.0, 1.0)
}

fn compute_wipe(
    c: &VisualCluster,
    is_rtl_line: bool,
    line_start: f32,
    line_width: f32,
    local_start: f32,
    local_end: f32,
    active_syl_idx: i32,
    active_line_idx: i32,
    cur_gx: f32,
    is_active_syl_last_of_line: bool,
    active_syl_progress: f32,
    gradient_width: f32,
) -> WipeResult {
    let half_gradient_width = gradient_width / 2.0;
    let last_syl_idx = if c.last_syllable_index != -1 {
        c.last_syllable_index
    } else {
        c.syllable_index
    };
    let is_part_of_active_syl = c.syllable_index != -1
        && active_syl_idx >= c.syllable_index
        && active_syl_idx <= last_syl_idx;
    let effective_line_idx = if is_part_of_active_syl {
        c.line_idx as i32
    } else {
        active_line_idx
    };
    let raw_local_x = cur_gx - line_start;
    if c.syllable_index != -1 && active_syl_idx >= 0 && last_syl_idx < active_syl_idx {
        return WipeResult {
            mode: WipeMode::Past,
            band_start: 0.0,
            band_end: 0.0,
        };
    }
    let brush_shift = if c.line_idx as i32 == effective_line_idx && is_active_syl_last_of_line {
        active_syl_progress * half_gradient_width
    } else {
        0.0
    };
    let local_x = if active_syl_idx == -1 {
        -gradient_width * 2.0
    } else if is_part_of_active_syl {
        raw_local_x + brush_shift
    } else if (c.line_idx as i32) < active_line_idx {
        line_width + gradient_width * 2.0
    } else if (c.line_idx as i32) > active_line_idx {
        -gradient_width * 2.0
    } else {
        raw_local_x + brush_shift
    };
    if local_x >= local_end + half_gradient_width {
        return WipeResult {
            mode: WipeMode::Past,
            band_start: 0.0,
            band_end: 0.0,
        };
    }
    if local_x <= local_start - half_gradient_width {
        return WipeResult {
            mode: WipeMode::Unlit,
            band_start: 0.0,
            band_end: 0.0,
        };
    }
    let rel_wiper_x = local_x - local_start;
    let (band_start, band_end);
    if local_x < half_gradient_width {
        let grow_progress = (local_x / half_gradient_width).clamp(0.0, 1.0);
        let grow_width = (gradient_width * grow_progress).max(0.1);
        if is_rtl_line {
            band_start = c.width + local_start;
            band_end = c.width + local_start - grow_width;
        } else {
            band_start = -local_start;
            band_end = grow_width - local_start;
        }
    } else if is_rtl_line {
        band_start = c.width - (rel_wiper_x - half_gradient_width);
        band_end = c.width - (rel_wiper_x + half_gradient_width);
    } else {
        band_start = rel_wiper_x - half_gradient_width;
        band_end = rel_wiper_x + half_gradient_width;
    }
    WipeResult {
        mode: WipeMode::Band,
        band_start,
        band_end,
    }
}

fn active_envelope(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    if p < 0.2 {
        p / 0.2
    } else if p > 0.8 {
        (1.0 - p) / 0.2
    } else {
        1.0
    }
}

pub(crate) fn line_cells(line: &LyricLine, pos: f64) -> Vec<AnimCell> {
    let main: Vec<char> = line.text.chars().collect();
    let n = main.len();
    if n == 0 {
        return Vec::new();
    }
    let aligned = align_syllables(&line.words, &main);
    let reconstructed = reconstruct_words(&aligned, &main);
    let mut metas = build_initial_metas(&main);
    mark_heavy_metas(&mut metas, &aligned, &reconstructed, &main);
    let clusters = build_visual_clusters(&metas, &aligned);
    let (start_x, end_x) = build_syllable_bounds(&aligned, n);
    let pos_ms = (pos * 1000.0).round() as i64;
    let active_syl_idx = active_syllable_index(&aligned, pos_ms);
    let gradient_width = 1.0f32;
    let line_width = n as f32;

    let active_syl = if active_syl_idx >= 0 {
        aligned.get(active_syl_idx as usize)
    } else {
        None
    };
    let active_syl_progress = if let Some(s) = active_syl {
        let ss_ms = (s.start_time * 1000.0) as i64;
        let se_ms = (s.end_time * 1000.0) as i64;
        let dur = (se_ms - ss_ms).max(1);
        ((pos_ms - ss_ms).clamp(0, dur) as f32) / dur as f32
    } else {
        0.0
    };
    let cur_gx = if let Some(s) = active_syl {
        let idx = active_syl_idx as usize;
        let ss_ms = (s.start_time * 1000.0) as i64;
        let se_ms = (s.end_time * 1000.0) as i64;
        syllable_wipe_position(pos_ms, ss_ms, se_ms, start_x[idx], end_x[idx])
    } else {
        0.0
    };
    let active_line_idx = if active_syl_idx >= 0 { 0 } else { -1 };
    let is_active_syl_last_of_line =
        active_syl_idx >= 0 && active_syl_idx == aligned.len() as i32 - 1;
    let mut word_glows = vec![0.0f32; n];
    let mut word_wobbles = vec![0.0f32; n];
    let mut word_nudges = vec![0.0f32; n];
    for word in &reconstructed {
        let start = word.start_index.min(n);
        let end = word.end_index.min(n);
        if start >= end {
            continue;
        }
        let w_start = word.word_start_ms;
        let duration = (word.word_end_ms - w_start).max(100);
        let w_end = w_start + duration;
        let progress = ((pos_ms - w_start) as f32 / duration as f32).clamp(0.0, 1.0);
        let is_sung = pos_ms > w_end;
        let is_active = pos_ms >= w_start && pos_ms <= w_end;
        let factor = if is_sung {
            1.0
        } else if is_active {
            progress
        } else {
            0.0
        };
        let fade_factor =
            (factor * 5.0).clamp(0.0, 1.0) * ((1.0 - factor) * 8.0).clamp(0.0, 1.0);
        let impact_factor = expressive_impact_base(word) * fade_factor;
        let glow = if !is_sung && factor > 0.001 && impact_factor > 0.01 {
            (impact_factor * 0.6).clamp(0.0, 0.6)
        } else {
            0.0
        };
        let wobble = expressive_wobble(w_start, pos_ms);
        let count = end - start;
        for ci in start..end {
            let char_lp = expressive_glyph_progress(progress, ci - start, count);
            let nudge = if !is_sung && factor > 0.0 {
                (0.038
                    * (char_lp * std::f32::consts::PI).sin()
                    * (-3.0 * char_lp).exp())
                .max(0.0)
            } else {
                0.0
            };
            word_glows[ci] = glow;
            word_wobbles[ci] = wobble;
            word_nudges[ci] = nudge;
        }
    }
    let mut cells = vec![AnimCell::with_state(STATE_UNLIT); n];
    for c in &clusters {
        let grow = if c.is_heavy {
            grow_fraction(c, pos_ms)
        } else {
            0.0
        };
        let mut sample = EmphasisSample::default();
        if c.is_heavy {
            let table = build_emphasis_table(c);
            sample_emphasis(&table, grow, &mut sample);
        }
        let pulse = sample.pulse * c.intensity;
        let glow = c.char_shadow_intensity * sample.glow;
        let shift = c.norm_x * pulse;
        let last_syl_idx = if c.last_syllable_index != -1 {
            c.last_syllable_index
        } else {
            c.syllable_index
        };
        let active = if !c.is_heavy
            && active_syl_idx >= 0
            && c.syllable_index != -1
            && active_syl_idx >= c.syllable_index
            && active_syl_idx <= last_syl_idx
        {
            active_envelope(active_syl_progress)
        } else {
            0.0
        };
        if c.is_heavy && grow > 0.0 && grow < 1.0 {
            for ci in c.start..c.end.min(n) {
                cells[ci] = AnimCell {
                    state: STATE_TRANSITION,
                    grow,
                    lift: sample.lift,
                    pulse,
                    glow,
                    active,
                    shift,
                    band: 0.0,
                    heavy: true,
                    wobble: 0.0,
                    nudge: 0.0,
                    word_glow: 0.0,
                };
            }
            continue;
        }
        let wipe = compute_wipe(
            c,
            false,
            0.0,
            line_width,
            c.x,
            c.x + c.width,
            active_syl_idx,
            active_line_idx,
            cur_gx,
            is_active_syl_last_of_line,
            active_syl_progress,
            gradient_width,
        );
        for ci in c.start..c.end.min(n) {
            let (state, band) = match wipe.mode {
                WipeMode::Past => (STATE_LIT, 0.0),
                WipeMode::Unlit => (STATE_UNLIT, 0.0),
                WipeMode::Band => {
                    let cell_center = (ci - c.start) as f32 + 0.5;
                    let denom = wipe.band_end - wipe.band_start;
                    let t = if denom.abs() > 1e-6 {
                        (cell_center - wipe.band_start) / denom
                    } else if cell_center >= wipe.band_start {
                        1.0
                    } else {
                        0.0
                    };
                    let state = if t <= 0.1 {
                        STATE_LIT
                    } else if t >= 0.9 {
                        STATE_UNLIT
                    } else {
                        STATE_TRANSITION
                    };
                    let band = if t > 0.0 && t < 1.0 {
                        (1.0 - (2.0 * t - 1.0).abs()).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (state, band)
                }
            };
            cells[ci] = AnimCell {
                state,
                grow,
                lift: sample.lift,
                pulse,
                glow,
                active,
                shift,
                band,
                heavy: c.is_heavy,
                wobble: 0.0,
                nudge: 0.0,
                word_glow: 0.0,
            };
        }
    }
    for ci in 0..n {
        cells[ci].word_glow = word_glows[ci];
        cells[ci].wobble = word_wobbles[ci];
        cells[ci].nudge = word_nudges[ci];
    }
    cells
}

#[cfg(test)]
pub(crate) fn line_states(line: &LyricLine, pos: f64) -> Vec<u8> {
    line_cells(line, pos).into_iter().map(|c| c.state).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(t: f64, end: f64, text: &str, trailing_space: bool) -> LyricWord {
        LyricWord {
            t,
            end,
            text: text.to_string(),
            trailing_space,
        }
    }

    fn line(text: &str, words: Vec<LyricWord>) -> LyricLine {
        LyricLine {
            t: 0.0,
            end: None,
            text: text.to_string(),
            words,
        }
    }

    #[test]
    fn aligns_syllables_case_insensitively_and_merges_into_words() {
        let main: Vec<char> = "Straightening petals".chars().collect();
        let words = vec![
            word(12.04, 13.1, "Straight", false),
            word(12.44, 13.1, "en", false),
            word(12.73, 13.1, "ing", true),
            word(13.1, 14.0, "petals", false),
        ];
        let aligned = align_syllables(&words, &main);
        assert_eq!(aligned.len(), 4);
        assert_eq!(aligned[0].start_offset, 0);
        assert_eq!(aligned[0].end_offset, 8);
        assert_eq!(aligned[3].start_offset, 14);
        assert_eq!(aligned[3].end_offset, 20);
        let recon = reconstruct_words(&aligned, &main);
        assert_eq!(recon.len(), 2);
        assert_eq!(recon[0].start_index, 0);
        assert_eq!(recon[0].end_index, 13);
        assert_eq!(recon[1].start_index, 14);
        assert_eq!(recon[1].end_index, 20);
    }

    #[test]
    fn heavy_eligibility_requires_duration_and_short_word() {
        let main: Vec<char> = "hi there".chars().collect();
        let words = vec![
            word(1.0, 1.4, "hi", true),
            word(2.0, 3.2, "there", false),
        ];
        let aligned = align_syllables(&words, &main);
        let recon = reconstruct_words(&aligned, &main);
        let mut metas = build_initial_metas(&main);
        mark_heavy_metas(&mut metas, &aligned, &recon, &main);
        assert!(!metas[0].is_heavy);
        assert!(metas[3].is_heavy);
        assert_eq!(metas[3].word_index, 1);
        assert!(metas[3].char_delay_ms > 0);
    }

    #[test]
    fn white_space_makes_reconstructed_word_break() {
        let main: Vec<char> = "one two".chars().collect();
        let words = vec![
            word(0.0, 1.0, "one", true),
            word(1.0, 2.0, "two", false),
        ];
        let aligned = align_syllables(&words, &main);
        let recon = reconstruct_words(&aligned, &main);
        assert_eq!(recon.len(), 2);
    }

    #[test]
    fn states_unlit_before_first_word_and_lit_after_last() {
        let l = line(
            "one two",
            vec![
                word(1.0, 1.4, "one", true),
                word(2.0, 2.4, "two", false),
            ],
        );
        assert_eq!(line_states(&l, 0.5), vec![1; 7]);
        assert_eq!(line_states(&l, 2.5), vec![0; 7]);
    }

    #[test]
    fn states_wipe_moves_across_characters() {
        let l = line(
            "one two",
            vec![
                word(1.0, 1.5, "one", true),
                word(2.0, 2.5, "two", false),
            ],
        );
        let s = line_states(&l, 1.25);
        assert_eq!(s[3], 1);
        assert!(s[0] <= 2);
        assert!(s.iter().all(|x| *x <= 2));
        assert!(s[0] == 0 || s[0] == 2);
        let done = line_states(&l, 1.7);
        assert_eq!(&done[0..3], &[0, 0, 0]);
        assert_eq!(&done[4..7], &[1, 1, 1]);
    }

    #[test]
    fn heavy_word_bolds_while_growing() {
        let l = line("hi", vec![word(1.0, 2.0, "hi", false)]);
        let growing = line_states(&l, 1.5);
        assert_eq!(growing, vec![2, 2]);
        let lidded = line_states(&l, 4.5);
        assert_eq!(lidded, vec![0, 0]);
    }

    #[test]
    fn emphasis_helpers_match_curve_endpoints() {
        assert_eq!(emphasis_spring(0.0, 1.0), 0.0);
        assert_eq!(emphasis_glow_opacity(0.0), 0.0);
        assert_eq!(emphasis_glow_opacity(1.0), 0.0);
        assert!((emphasis_glow_opacity(0.3) - 1.0).abs() < 1e-6);
        let c = VisualCluster {
            start: 0,
            end: 2,
            line_idx: 0,
            x: 0.0,
            width: 2.0,
            is_heavy: true,
            word_start_ms: 1000,
            word_end_ms: 2000,
            intensity: 1.0,
            char_shadow_intensity: 0.45,
            norm_x: 0.0,
            char_delay_ms: 100,
            char_translate_y_peak: 400.0,
            syllable_index: 0,
            last_syllable_index: 0,
        };
        let table = build_emphasis_table(&c);
        let mut out = EmphasisSample::default();
        sample_emphasis(&table, 0.0, &mut out);
        assert_eq!(out.lift, 0.0);
        sample_emphasis(&table, 1.0, &mut out);
        assert_eq!(out.lift, 1.0);
        assert_eq!(out.pulse, 0.0);
        assert!(emphasis_span_ms(&c) > 2000.0);
    }

    #[test]
    fn cells_carry_heavy_emphasis_motion_and_glow() {
        let l = line("bold", vec![word(1.0, 3.0, "bold", false)]);
        let cells = line_cells(&l, 1.5);
        let c = cells[0];
        assert_eq!(c.state, STATE_TRANSITION);
        assert!(c.heavy);
        assert!(c.grow > 0.0 && c.grow < 1.0);
        assert!(c.lift > 0.0);
        assert!(c.pulse > 0.0);
        assert!(c.glow > 0.0);
        let done = line_cells(&l, 10.0);
        assert_eq!(done[0].state, STATE_LIT);
        assert!(done[0].lift > 0.5);
        assert_eq!(done[0].pulse, 0.0);
        assert_eq!(done[0].glow, 0.0);
    }

    #[test]
    fn cells_lift_active_syllable_and_glow_wipe_band() {
        let active = line(
            "one two",
            vec![
                word(1.0, 1.6, "one", true),
                word(2.0, 2.6, "two", false),
            ],
        );
        let cells = line_cells(&active, 1.3);
        assert!(cells[0].active > 0.9);
        assert_eq!(cells[4].active, 0.0);
        let wipe = line("one two", vec![word(1.0, 1.5, "one", true)]);
        let wcells = line_cells(&wipe, 1.25);
        assert!(wcells.iter().any(|c| c.band > 0.4));
        assert!(wcells.iter().any(|c| c.state == STATE_TRANSITION && c.band > 0.4));
    }

    #[test]
    fn compute_wipe_returns_past_and_unlit_modes() {
        let c = VisualCluster {
            start: 0,
            end: 3,
            line_idx: 0,
            x: 0.0,
            width: 3.0,
            is_heavy: false,
            word_start_ms: 0,
            word_end_ms: 0,
            intensity: 0.0,
            char_shadow_intensity: 0.0,
            norm_x: 0.0,
            char_delay_ms: 0,
            char_translate_y_peak: 0.0,
            syllable_index: 0,
            last_syllable_index: 0,
        };
        let past = compute_wipe(&c, false, 0.0, 9.0, 0.0, 3.0, 1, 0, 4.0, false, 0.0, 1.0);
        assert_eq!(past.mode, WipeMode::Past);
        let unlit = compute_wipe(&c, false, 0.0, 9.0, 0.0, 3.0, 0, 0, -2.0, false, 0.0, 1.0);
        assert_eq!(unlit.mode, WipeMode::Unlit);
        let none = compute_wipe(&c, false, 0.0, 9.0, 0.0, 3.0, -1, -1, 0.0, false, 0.0, 1.0);
        assert_eq!(none.mode, WipeMode::Unlit);
    }
}
