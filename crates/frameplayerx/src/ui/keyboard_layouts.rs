//! Where the on-screen keyboard's keys are in each language the interface
//! comes in.

use crate::input::ime::Method;

/// The keys of one language's keyboard.
#[derive(Debug)]
pub struct Layout {
    /// One of [`crate::i18n::LANGUAGES`].
    pub language: &'static str,
    /// What the keys type.
    pub rows: [&'static str; 4],
    /// What they say, where that is something else.
    pub labels: Option<[&'static str; 4]>,
    /// On the key that comes back to these letters from the symbols.
    pub letters: &'static str,
    /// On the key that comes back to this keyboard from the English one.
    /// None when it has every English key in its usual place.
    pub switch: Option<&'static str>,
    /// The language's own letters, the first a held key offers.
    own: &'static str,
    /// What turns the keys into characters.
    pub method: Option<Composes>,
}

/// How a keyboard composes characters.
#[derive(Debug)]
pub struct Composes {
    pub method: Method,
    /// What to type, shown until something is.
    pub hint: &'static str,
    /// On the space bar while it offers characters for what is typed.
    pub convert: Option<&'static str>,
}

pub const ENGLISH: Layout = Layout {
    language: "en",
    rows: ["1234567890-", "qwertyuiop/", "asdfghjkl:_", "zxcvbnm.@?&"],
    labels: None,
    letters: "abc",
    switch: None,
    own: "",
    method: None,
};

/// English first, as in [`crate::i18n::LANGUAGES`].
pub static LAYOUTS: [Layout; 8] = [
    ENGLISH,
    Layout {
        language: "de",
        rows: ["1234567890-", "qwertzuiopü", "asdfghjklöä:", "yxcvbnmß./@"],
        switch: Some("DE"),
        own: "äöüß",
        ..ENGLISH
    },
    Layout {
        language: "es",
        rows: ["1234567890-", "qwertyuiop/", "asdfghjklñ:_", "zxcvbnm.@?&"],
        own: "áéíóúüñ¿¡",
        ..ENGLISH
    },
    Layout {
        language: "fr",
        rows: ["1234567890-", "azertyuiop/", "qsdfghjklm:@", "wxcvbnéèàç."],
        switch: Some("FR"),
        own: "éèêëàâæçîïôœùûüÿ",
        ..ENGLISH
    },
    Layout {
        language: "pl",
        own: "ąćęłńóśżź",
        ..ENGLISH
    },
    Layout {
        language: "ja",
        rows: ["1234567890-", "qwertyuiop", "asdfghjkl", "zxcvbnm,.?!"],
        labels: Some(["1234567890ー", "qwertyuiop", "asdfghjkl", "zxcvbnm、。？！"]),
        letters: "かな",
        switch: Some("あ"),
        method: Some(Composes {
            method: Method::Japanese,
            hint: "ローマ字",
            convert: Some("変換"),
        }),
        ..ENGLISH
    },
    Layout {
        language: "zh-CN",
        // The apostrophe parts sounds: xi'an.
        rows: ["1234567890-", "qwertyuiop", "asdfghjkl'", "zxcvbnm,.?!"],
        labels: Some(["1234567890-", "qwertyuiop", "asdfghjkl'", "zxcvbnm，。？！"]),
        letters: "拼音",
        switch: Some("中"),
        method: Some(Composes {
            method: Method::Pinyin,
            hint: "拼音",
            convert: None,
        }),
        ..ENGLISH
    },
    Layout {
        language: "zh-TW",
        rows: ["1234567890-", "qwertyuiop", "asdfghjkl;", "zxcvbnm,./"],
        labels: Some([
            "ㄅㄉˇˋㄓˊ˙ㄚㄞㄢㄦ",
            "ㄆㄊㄍㄐㄔㄗㄧㄛㄟㄣ",
            "ㄇㄋㄎㄑㄕㄘㄨㄜㄠㄤ",
            "ㄈㄌㄏㄒㄖㄙㄩㄝㄡㄥ",
        ]),
        letters: "注音",
        switch: Some("中"),
        method: Some(Composes {
            method: Method::Zhuyin,
            hint: "注音",
            convert: None,
        }),
        ..ENGLISH
    },
];

impl Layout {
    /// The keyboard for one of [`crate::i18n::LANGUAGES`], English's when
    /// this system can't compose its characters.
    pub fn of(language: &str) -> &'static Layout {
        Some(Layout::named(language))
            .filter(|l| l.usable())
            .unwrap_or(&LAYOUTS[0])
    }

    /// The same, whether or not this system can compose its characters.
    pub fn named(language: &str) -> &'static Layout {
        LAYOUTS
            .iter()
            .find(|l| l.language == language)
            .unwrap_or(&LAYOUTS[0])
    }

    /// Whether this system can compose its characters, if it has to.
    pub fn usable(&self) -> bool {
        self.method.as_ref().is_none_or(|m| m.method.available())
    }

    /// The accented forms of a letter, this language's own first.
    pub fn accents(&self, letter: char) -> Vec<char> {
        let lower = letter.to_lowercase().next().unwrap_or(letter);
        let Some(forms) = ACCENTS.iter().find(|a| a.0 == lower) else {
            return Vec::new();
        };
        let mut forms: Vec<char> = forms.1.chars().collect();
        forms.sort_by_key(|&c| self.own.chars().position(|o| o == c).unwrap_or(usize::MAX));
        if letter.is_uppercase() {
            forms = forms.into_iter().map(upper).collect();
        }
        forms
    }
}

/// The capital of a letter; itself if it has no single one (ß).
pub fn upper(c: char) -> char {
    let mut capital = c.to_uppercase();
    match (capital.next(), capital.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// What holding a key offers: the letters of the European languages written
/// in Latin ones.
const ACCENTS: [(char, &str); 19] = [
    ('a', "àáâäãåæāąă"),
    ('c', "çćčċ"),
    ('d', "ďđð"),
    ('e', "èéêëēęėě"),
    ('g', "ğģġ"),
    ('h', "ħ"),
    ('i', "ìíîïīįı"),
    ('k', "ķ"),
    ('l', "łľļĺ"),
    ('n', "ñńňņ"),
    ('o', "òóôöõøœő"),
    ('r', "řŕ"),
    ('s', "ßśšșş"),
    ('t', "ťțþ"),
    ('u', "ùúûüūůűų"),
    ('w', "ŵ"),
    ('y', "ýÿŷ"),
    ('z', "žźż"),
    ('?', "¿¡"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_interface_language_has_a_keyboard() {
        let languages = crate::i18n::LANGUAGES.map(|l| l.0);
        assert_eq!(LAYOUTS.each_ref().map(|l| l.language), languages);
        assert_eq!(Layout::of("xx").language, "en");
    }

    #[test]
    fn each_key_says_what_it_types() {
        for l in &LAYOUTS {
            if let Some(labels) = l.labels {
                for (row, label) in l.rows.iter().zip(labels) {
                    assert_eq!(row.chars().count(), label.chars().count(), "{label}");
                }
            }
        }
    }

    /// Only a keyboard that moves or lacks an English key needs the key that
    /// switches to the English one.
    #[test]
    fn a_keyboard_with_the_english_keys_in_place_has_no_switch() {
        for l in &LAYOUTS {
            let in_place = (ENGLISH.rows.iter().zip(l.rows))
                .all(|(en, row)| en.chars().all(|c| !c.is_alphabetic() || row.contains(c)))
                && (ENGLISH.rows.iter().zip(l.rows)).all(|(en, row)| {
                    let letters = |s: &str| {
                        s.chars()
                            .filter(char::is_ascii_alphabetic)
                            .collect::<String>()
                    };
                    letters(en) == letters(row)
                });
            assert_eq!(
                l.switch.is_none(),
                in_place && l.method.is_none(),
                "{}",
                l.language
            );
        }
    }

    /// Nothing a European language is written with is out of reach, whichever
    /// Latin keyboard is set.
    #[test]
    fn every_letter_of_the_european_languages_can_be_typed() {
        let wanted = "äöüß áéíóúñ¿¡ éèêëàâæçîïôœùûüÿ ąćęłńóśźż àèéìòù ãõâêôç åäö æøå \
                      čďěňřšťůýž ľĺŕ őű șțăîâ āčēģīķļņšūž ąčęėįšųūž čćđšž ċġħż ŵŷ";
        let en = &LAYOUTS[0];
        let offered: String = ENGLISH
            .rows
            .concat()
            .chars()
            .flat_map(|c| en.accents(c))
            .collect();
        let missing: String = wanted
            .chars()
            .filter(|c| !c.is_whitespace() && !offered.contains(*c))
            .collect();
        assert_eq!(missing, "");
    }

    #[test]
    fn a_languages_own_letters_come_first() {
        let first = |language: &str, letter| Layout::of(language).accents(letter)[0];
        assert_eq!(first("pl", 'a'), 'ą');
        assert_eq!(first("pl", 'z'), 'ż');
        assert_eq!(first("de", 'a'), 'ä');
        assert_eq!(first("fr", 'e'), 'é');
        assert_eq!(first("es", 'N'), 'Ñ');
        assert_eq!(first("de", 'S'), 'ß');
        assert!(LAYOUTS[0].accents('7').is_empty());
    }

    /// The Latin keyboards draw with the app's own font, which must have
    /// every letter on them.
    #[test]
    fn the_letters_have_glyphs() {
        let ctx = egui::Context::default();
        crate::ui::theme::apply(&ctx);
        let _ = ctx.run(Default::default(), |_| {});
        let mut used: String = LAYOUTS
            .iter()
            .filter(|l| l.method.is_none())
            .flat_map(|l| l.rows)
            .collect();
        for (letter, _) in ACCENTS {
            used.extend(ENGLISH.accents(letter));
            used.extend(ENGLISH.accents(upper(letter)));
        }
        let font = egui::FontId::proportional(25.0);
        let missing: String = used
            .chars()
            .filter(|c| !ctx.fonts(|f| f.has_glyph(&font, *c)))
            .collect();
        assert_eq!(missing, "");
    }
}
