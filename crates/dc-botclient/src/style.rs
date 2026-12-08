//! BOT-203: the play style of a bot (`--style <classic|human>`), one switch over every rule that makes a bot move and
//! aim more like a person. `classic` is the bot as it was before the switch existed, decision for decision (the
//! baseline of an A / B); `human` turns the newer rules on. Each rule names this switch in its own row. A DeCombat bot
//! rule, none of it a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-203 (proposed) classic

/// BOT-203: which rules a bot plays by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// The bot as it was: BOT-21..24 / BOT-90's capped turn and per-shot error, BOT-92's strafe flip, no cover run.
    #[default]
    Classic,
    /// The rules of BOT-204 and up.
    Human,
}

impl Style {
    /// `classic` or `human` (any case, spaces trimmed); `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "classic" => Some(Style::Classic),
            "human" => Some(Style::Human),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Style::Classic => "classic",
            Style::Human => "human",
        }
    }

    /// The rules of BOT-204 and up are on.
    pub fn human(self) -> bool {
        self == Style::Human
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BOT-203: the option's two words, and the default everywhere (the program, the session, the shooter) is classic.
    #[test]
    fn the_style_option_parses_and_classic_is_the_default() {
        assert_eq!(Style::parse("classic"), Some(Style::Classic));
        assert_eq!(Style::parse(" HUMAN "), Some(Style::Human));
        assert_eq!(Style::parse("legacy"), None);
        assert_eq!(Style::parse(""), None);
        assert_eq!(Style::default(), Style::Classic);
        assert!(!Style::Classic.human() && Style::Human.human());
        for s in [Style::Classic, Style::Human] {
            assert_eq!(Style::parse(s.name()), Some(s));
        }
        let cfg = crate::run::BotConfig::new("127.0.0.1:1".parse().unwrap(), "b");
        assert_eq!(cfg.style, Style::Classic);
        assert_eq!(crate::session::GameConfig::new("b").style, Style::Classic);
        assert_eq!(crate::shooter::ShooterConfig::default().style, Style::Classic);
    }
}
