use crate::{i18n::Lang, settings::Settings};
use std::{io, path::Path, sync::LazyLock};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const NOTES: &str = include_str!(concat!(
    "../.github/release-notes/v",
    env!("CARGO_PKG_VERSION"),
    ".md"
));
const KOREAN_NOTES: &str = include_str!(concat!(
    "../.github/release-notes/v",
    env!("CARGO_PKG_VERSION"),
    ".ko.md"
));

#[derive(Debug, Default, PartialEq)]
pub struct Notes {
    pub intro: Vec<String>,
    pub sections: Vec<Section>,
}

#[derive(Debug, PartialEq)]
pub struct Section {
    pub heading: String,
    pub items: Vec<Item>,
}

#[derive(Debug, PartialEq)]
pub struct Item {
    pub title: Option<String>,
    pub body: String,
}

pub fn parse(markdown: &str) -> Vec<Notes> {
    let mut parts = vec![Notes::default()];
    let mut heading: Option<String> = None;
    for line in markdown.lines().map(str::trim) {
        let Some(notes) = parts.last_mut() else {
            break;
        };
        if line == "---" {
            parts.push(Notes::default());
            heading = None;
        } else if let Some(title) = line.strip_prefix("## ") {
            heading = Some(plain(title));
        } else if let Some(bullet) = line.strip_prefix("- ") {
            let title = heading.clone().unwrap_or_default();
            if notes
                .sections
                .last()
                .is_none_or(|last| last.heading != title)
            {
                notes.sections.push(Section {
                    heading: title,
                    items: Vec::new(),
                });
            }
            if let Some(section) = notes.sections.last_mut() {
                section.items.push(item(bullet));
            }
        } else if !line.is_empty() && heading.is_none() && notes.sections.is_empty() {
            notes.intro.push(plain(line));
        }
    }
    parts.retain(|notes| *notes != Notes::default());
    parts
}

fn item(bullet: &str) -> Item {
    if let Some((title, rest)) = bullet
        .strip_prefix("**")
        .and_then(|rest| rest.split_once("**"))
    {
        let body = rest.trim_start_matches([' ', '—', '。', ':', '：', '.']);
        return Item {
            title: Some(plain(title)),
            body: plain(body),
        };
    }
    Item {
        title: None,
        body: plain(bullet),
    }
}

fn plain(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        let link = rest[start + 1..]
            .split_once("](")
            .and_then(|(label, tail)| {
                tail.split_once(')')
                    .map(|(_, remainder)| (label, remainder))
            });
        let Some((label, remainder)) = link else {
            break;
        };
        result.push_str(&rest[..start]);
        result.push_str(label);
        rest = remainder;
    }
    result.push_str(rest);
    result.replace("**", "").replace('`', "")
}

fn localized(markdown: &str, index: usize) -> Notes {
    let mut parts = parse(markdown);
    if parts.is_empty() {
        return Notes::default();
    }
    let index = if index < parts.len() { index } else { 0 };
    parts.swap_remove(index)
}

pub fn bundled(language: Lang) -> &'static Notes {
    static ENGLISH: LazyLock<Notes> = LazyLock::new(|| localized(NOTES, 0));
    static JAPANESE: LazyLock<Notes> = LazyLock::new(|| localized(NOTES, 1));
    static KOREAN: LazyLock<Notes> = LazyLock::new(|| localized(KOREAN_NOTES, 0));
    match language {
        Lang::En => &ENGLISH,
        Lang::Ja => &JAPANESE,
        Lang::Ko => &KOREAN,
    }
}

fn core_version(version: &str) -> Option<[u64; 3]> {
    let core = version.split(['-', '+']).next()?;
    let mut numbers = core.split('.').map(|part| part.parse().ok());
    let version = [numbers.next()??, numbers.next()??, numbers.next()??];
    numbers.next().is_none().then_some(version)
}

fn is_newer(current: &str, seen: Option<&str>) -> bool {
    match (core_version(current), seen.and_then(core_version)) {
        (Some(current), Some(seen)) => current > seen,
        _ => true,
    }
}

pub fn on_launch(settings: &mut Settings, settings_existed: bool, current: &str) -> bool {
    if !settings_existed {
        settings.last_seen_release_notes_version = Some(current.to_owned());
        return false;
    }
    is_newer(current, settings.last_seen_release_notes_version.as_deref())
}

pub fn acknowledge(settings: &mut Settings, directory: &Path, current: &str) -> io::Result<()> {
    settings.last_seen_release_notes_version = Some(current.to_owned());
    settings.save(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn launch(directory: &Path, current: &str) -> (Settings, bool) {
        let existed = Settings::saved(directory);
        let mut settings = Settings::load(directory).unwrap();
        let show = on_launch(&mut settings, existed, current);
        (settings, show)
    }

    #[test]
    fn parses_intro_sections_titles_and_plain_text() {
        let parts = parse(
            "Intro with a [link](https://example.test).\n\n## What's new\n\n- **Title** — Uses `code` and **bold**.\n- Plain item\n\nInstall text.\n\n---\n\n紹介。\n\n## 主な変更\n\n- **翻訳**。本文。\n",
        );
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].intro, ["Intro with a link."]);
        assert_eq!(parts[0].sections[0].heading, "What's new");
        assert_eq!(
            parts[0].sections[0].items,
            [
                Item {
                    title: Some("Title".into()),
                    body: "Uses code and bold.".into(),
                },
                Item {
                    title: None,
                    body: "Plain item".into(),
                },
            ]
        );
        assert_eq!(parts[1].sections[0].items[0].title.as_deref(), Some("翻訳"));
        assert_eq!(parts[1].sections[0].items[0].body, "本文。");
    }

    #[test]
    fn bundled_notes_cover_every_language() {
        for language in Lang::ALL {
            let notes = bundled(language);
            assert!(!notes.intro.is_empty(), "{language:?}");
            assert_eq!(notes.sections[0].items.len(), 3, "{language:?}");
        }
        assert_ne!(bundled(Lang::Ja), bundled(Lang::En));
        assert_ne!(bundled(Lang::Ko), bundled(Lang::En));
    }

    #[test]
    fn a_fresh_install_records_the_version_without_a_popup() {
        let directory = tempfile::tempdir().unwrap();
        let (settings, show) = launch(directory.path(), "1.2.1");
        assert!(!show);
        assert_eq!(
            settings.last_seen_release_notes_version.as_deref(),
            Some("1.2.1")
        );
        assert!(!Settings::saved(directory.path()));
    }

    #[test]
    fn a_saved_fresh_install_stays_quiet_on_the_next_launch() {
        let directory = tempfile::tempdir().unwrap();
        let (settings, _) = launch(directory.path(), "1.2.1");
        settings.save(directory.path()).unwrap();
        assert!(Settings::saved(directory.path()));
        let (settings, show) = launch(directory.path(), "1.2.1");
        assert!(!show);
        assert_eq!(
            settings.last_seen_release_notes_version.as_deref(),
            Some("1.2.1")
        );
    }

    #[test]
    fn an_upgrade_from_1_2_0_shows_the_popup_until_dismissed() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("settings.json"),
            r#"{"osc_port":9100}"#,
        )
        .unwrap();
        let (mut settings, show) = launch(directory.path(), "1.2.1");
        assert!(show);
        assert!(launch(directory.path(), "1.2.1").1);
        acknowledge(&mut settings, directory.path(), "1.2.1").unwrap();
        let (settings, show) = launch(directory.path(), "1.2.1");
        assert!(!show);
        assert_eq!(settings.osc_port, 9100);
    }

    #[test]
    fn only_an_older_seen_version_shows_the_popup() {
        for (seen, expected) in [
            ("1.2.0", true),
            ("1.1.9", true),
            ("0.9.0", true),
            ("not a version", true),
            ("1.2.1", false),
            ("1.3.0", false),
            ("1.10.0", false),
        ] {
            let mut settings = Settings {
                last_seen_release_notes_version: Some(seen.into()),
                ..Settings::default()
            };
            assert_eq!(on_launch(&mut settings, true, "1.2.1"), expected, "{seen}");
        }
    }
}
