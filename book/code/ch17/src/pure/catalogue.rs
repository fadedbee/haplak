//! The shop's first catalogue: what it sells on the day it opens.

use crate::pure::models::Product;
use haplak::db::AgreedTime;

// ANCHOR: first
/// The products the shop opens with. The database gives each its id as
/// it's added: until then, 0.
pub fn first_products() -> Vec<Product> {
    let product =
        |code: &str, name: &str, pence, stock, text: &str| Product {
            id: 0,
            code: code.into(),
            name: name.into(),
            price_pence: pence,
            stock,
            description: text.into(),
            picture: None,
            added_at: Some(AgreedTime::on_commit()),
            discontinued: false,
        };
    vec![
        product(
            "brown-betty-4",
            "Brown Betty teapot, four cups",
            2400,
            6,
            "The classic round teapot, in red clay with a brown glaze.",
        ),
        product(
            "brown-betty-6",
            "Brown Betty teapot, six cups",
            2800,
            4,
            "The same teapot, for a bigger table.",
        ),
        product(
            "glass-teapot",
            "Glass teapot with infuser",
            1950,
            10,
            "Watch the leaves open as the tea brews.",
        ),
        product(
            "cast-iron-kettle",
            "Cast-iron kettle",
            6500,
            2,
            "Heavy, slow and handsome, for the stove or the fire.",
        ),
        product(
            "whistling-kettle",
            "Whistling stovetop kettle",
            3400,
            5,
            "It tells you when the water boils.",
        ),
        product(
            "baking-at-home",
            "Baking at Home",
            1800,
            1,
            "Breads, cakes and biscuits for every week of the year.",
        ),
        product(
            "the-bread-book",
            "The Bread Book",
            2200,
            3,
            "Sourdough from the first starter to the last crumb.",
        ),
        product(
            "linen-tea-towel",
            "Linen tea towel",
            900,
            20,
            "Dries a teapot without a streak.",
        ),
    ]
}
// ANCHOR_END: first

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_product_has_a_code_of_its_own_and_a_price() {
        let products = first_products();
        let mut codes: Vec<&str> =
            products.iter().map(|p| p.code.as_str()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), products.len());
        assert!(products.iter().all(|p| p.price_pence > 0));
    }
}
