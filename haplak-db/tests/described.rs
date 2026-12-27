//! What `#[haplak_db::model]` tells `query!` about a model: a hidden macro, reached by the
//! model's own name, that hands the model's description to the macro it is given.

use serde::{Deserialize, Serialize};

/// Stands in for `query!`'s inner macro: the description, as a string.
macro_rules! described {
    (@model { $($d:tt)* }) => {
        crate::squash(stringify!($($d)*))
    };
    (@model { $($d:tt)* } @model { $($e:tt)* }) => {
        [crate::squash(stringify!($($d)*)), crate::squash(stringify!($($e)*))]
    };
}

/// Without its spaces, which `stringify!` places as it likes.
fn squash(s: &str) -> String {
    s.split_whitespace().collect()
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Customer {
    #[primary_key]
    pub id: u64,
    pub name: String,
}

pub mod shop {
    use super::Customer;
    use haplak_db::Ref;
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 2, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Order {
        #[primary_key]
        pub id: u64,
        #[index]
        pub day: u32,
        pub customer: Ref<Customer>,
        #[sum(by = day)]
        pub total_pence: i64,
    }

    /// The model before, kept for a migration: its macro doesn't clash with the new one's.
    pub mod v0 {
        use serde::{Deserialize, Serialize};

        #[haplak_db::model(table_id = 2, version = 0)]
        #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
        pub struct Order {
            #[primary_key]
            pub id: u64,
        }
    }

    /// Seen only in this crate.
    #[haplak_db::model(table_id = 3, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[allow(dead_code)]
    pub(crate) struct Note {
        #[primary_key]
        pub id: u64,
        pub about: Option<Ref<Order>>,
    }

    /// Seen only in this module.
    #[haplak_db::model(table_id = 4, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[allow(dead_code)]
    struct Secret {
        #[primary_key]
        id: u64,
    }

    pub fn secret() -> String {
        Secret! { {described} }
    }
}

#[test]
fn a_model_is_described_wherever_its_name_is_in_scope() {
    let customer = Customer! { {described} };
    assert_eq!(customer, "name(Customer)table_id(1)version(1)primary_key([id](u64))fields[{id(u64)}{name(String)}]indexes[]sums[]");

    let order = shop::Order! { {described} };
    assert!(order.starts_with("name(Order)table_id(2)version(1)"), "{order}");
    assert!(order.contains("{customer(Ref<Customer>)reference(Ref<Customer>)}"), "{order}");
    assert!(order.contains("{\"day\"(u32)field(day)}") && order.contains("{\"customer\"(Ref<Customer>)field(customer)}"), "{order}");
    assert!(order.contains("sums[{\"total_pence_by_day\"(i128)of(total_pence)by(day)}]"), "{order}");

    let old = shop::v0::Order! { {described} };
    assert!(old.starts_with("name(Order)table_id(2)version(0)"), "{old}");

    use shop::Note;
    let note = Note! { {described} };
    assert!(note.contains("{about(Option<Ref<Order>>)optionalreference(Ref<Order>)}"), "{note}");
    assert!(note.contains("{\"about\"(Ref<Order>)field(about)optional}"), "{note}");

    assert!(shop::secret().starts_with("name(Secret)"));

    // A model declared in a function.
    #[haplak_db::model(table_id = 5, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[allow(dead_code)]
    struct Local {
        #[primary_key]
        id: u64,
    }
    assert!(Local! { {described} }.starts_with("name(Local)table_id(5)"));
}

#[test]
fn a_join_chains_the_descriptions() {
    // `Order! { {Customer!} {described} }` would need `Customer!`'s braces: the callback is
    // any path, so chain by hand as `query!` will.
    macro_rules! then_customer {
        (@model { $($d:tt)* }) => {
            Customer! { {described} @model { $($d)* } }
        };
    }
    let [customer, order] = shop::Order! { {then_customer} };
    assert!(customer.starts_with("name(Customer)") && order.starts_with("name(Order)"));
}
