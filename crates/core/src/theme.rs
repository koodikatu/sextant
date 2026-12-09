//! The user's choice of theme.

/// Which theme the user wants: the one matching the system's light or dark appearance, or always
/// the light or the dark one.
///
/// This is a user setting. The UI applies it; the settings store saves it by its
/// [`ThemePreference::key`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemePreference {
    /// Follow the system: the light theme when the system is light, the dark one when it is dark.
    #[default]
    System,
    /// Always the light theme.
    Light,
    /// Always the dark theme.
    Dark,
}

impl ThemePreference {
    /// Every preference, the default first.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// A stable, untranslated key for files and lookups, such as `dark`.
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The preference for a [`ThemePreference::key`].
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preference| preference.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn following_the_system_is_the_default() {
        assert_eq!(ThemePreference::default(), ThemePreference::System);
        assert_eq!(ThemePreference::ALL[0], ThemePreference::default());
    }

    #[test]
    fn keys_are_stable_and_round_trip() {
        let keys: Vec<_> = ThemePreference::ALL.map(ThemePreference::key).to_vec();
        assert_eq!(keys, ["system", "light", "dark"]);
        for preference in ThemePreference::ALL {
            assert_eq!(
                ThemePreference::from_key(preference.key()),
                Some(preference)
            );
        }
        assert_eq!(ThemePreference::from_key("Dark"), None);
        assert_eq!(ThemePreference::from_key(""), None);
    }
}
