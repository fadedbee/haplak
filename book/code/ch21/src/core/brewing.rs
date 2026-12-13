//! The brewing guide on the home page: how hot, and for how long, to brew
//! each kind of tea.

use haplak::msg;
use haplak::view::Message;

// ANCHOR: tea
/// A kind of tea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tea {
    Black,
    Green,
    White,
    Oolong,
    Herbal,
    PuErh,
    Jasmine,
    Rooibos,
}

impl Tea {
    /// Every kind.
    pub const ALL: [Tea; 8] = [
        Tea::Black,
        Tea::Green,
        Tea::White,
        Tea::Oolong,
        Tea::Herbal,
        Tea::PuErh,
        Tea::Jasmine,
        Tea::Rooibos,
    ];

    /// The kinds the home page offers, in its order: a choice, not
    /// every kind.
    pub const ON_PAGE: [Tea; 5] =
        [Tea::Black, Tea::Green, Tea::White, Tea::Oolong, Tea::Herbal];

    /// Its name in the page's events: `phx-value-tea="green"`.
    pub fn name(self) -> &'static str {
        match self {
            Tea::Black => "black",
            Tea::Green => "green",
            Tea::White => "white",
            Tea::Oolong => "oolong",
            Tea::Herbal => "herbal",
            Tea::PuErh => "pu-erh",
            Tea::Jasmine => "jasmine",
            Tea::Rooibos => "rooibos",
        }
    }

    /// The tea an event names, if it names one.
    pub fn from_name(name: &str) -> Option<Tea> {
        Tea::ALL.into_iter().find(|tea| tea.name() == name)
    }

    /// What the page calls it, in the viewer's language.
    pub fn label(self) -> Message {
        match self {
            Tea::Black => msg!("app-tea-black"),
            Tea::Green => msg!("app-tea-green"),
            Tea::White => msg!("app-tea-white"),
            Tea::Oolong => msg!("app-tea-oolong"),
            Tea::Herbal => msg!("app-tea-herbal"),
            Tea::PuErh => msg!("app-tea-pu-erh"),
            Tea::Jasmine => msg!("app-tea-jasmine"),
            Tea::Rooibos => msg!("app-tea-rooibos"),
        }
    }

    /// How to brew it: the water's temperature, in °C, and for how many
    /// minutes.
    pub fn brew(self) -> (u32, u32) {
        match self {
            Tea::Black | Tea::Herbal => (100, 4),
            Tea::Green => (80, 2),
            Tea::White => (85, 3),
            Tea::Oolong => (90, 3),
            Tea::PuErh => (95, 4),
            Tea::Jasmine => (80, 3),
            Tea::Rooibos => (100, 5),
        }
    }
}
// ANCHOR_END: tea

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tea_is_found_by_its_name() {
        for tea in Tea::ALL {
            assert_eq!(Tea::from_name(tea.name()), Some(tea));
        }
        assert_eq!(Tea::from_name("coffee"), None);
    }

    #[test]
    fn the_page_offers_some_of_the_teas() {
        assert!(Tea::ON_PAGE.iter().all(|tea| Tea::ALL.contains(tea)));
        assert!(Tea::ON_PAGE.len() < Tea::ALL.len());
    }

    #[test]
    fn green_tea_is_brewed_cooler() {
        assert_eq!(Tea::Green.brew(), (80, 2));
    }
}
// ANCHOR_END: tests
