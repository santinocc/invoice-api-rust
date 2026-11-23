#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TaxRate {
    Reduced,
    Standard,
}

impl TaxRate {
    pub fn percent(self) -> i64 {
        match self {
            TaxRate::Reduced => 8,
            TaxRate::Standard => 10,
        }
    }
}

pub struct LineItem {
    pub tax_rate: TaxRate,
    pub description: String,
    pub quantity: i32,
    pub unit_price: i64,
}
impl LineItem {
    pub fn amount(&self) -> i64 {
        i64::from(self.quantity) * self.unit_price
    }
}

#[derive(Debug, PartialEq)]
pub struct Totals {
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
}

pub fn calculate_totals(items: &[LineItem]) -> Totals {
    let mut reduced = 0;
    let mut standard = 0;

    for item in items {
        match item.tax_rate {
            TaxRate::Reduced => reduced += item.amount(),
            TaxRate::Standard => standard += item.amount(),
        }
    }

    let subtotal = reduced + standard;
    let tax =
        reduced * TaxRate::Reduced.percent() / 100 + standard * TaxRate::Standard.percent() / 100;

    Totals {
        subtotal,
        tax,
        total: subtotal + tax,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_is_quantity_times_unit_price() {
        let item = LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("example1"),
            quantity: 3,
            unit_price: 120,
        };

        assert_eq!(item.amount(), 360);
    }

    #[test]
    fn reduced_rate_is_8_percent() {
        assert_eq!(TaxRate::Reduced.percent(), 8);
    }

    #[test]
    fn amount_is_0() {
        let item = LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("example2"),
            quantity: 2,
            unit_price: 0,
        };

        assert_eq!(item.amount(), 0);
    }

    #[test]
    fn one_standard_item() {
        let items = [LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("item"),
            quantity: 1,
            unit_price: 1000,
        }];

        assert_eq!(
            calculate_totals(&items),
            Totals {
                subtotal: 1000,
                tax: 100,
                total: 1100,
            }
        );
    }

    #[test]
    fn one_reduced_and_one_standard_item() {
        let line_item1 = LineItem {
            tax_rate: TaxRate::Reduced,
            description: String::from("item"),
            quantity: 1,
            unit_price: 1000,
        };
        let line_item2 = LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("item"),
            quantity: 1,
            unit_price: 1000,
        };
        let items = [line_item1, line_item2];

        assert_eq!(
            calculate_totals(&items),
            Totals {
                subtotal: 2000,
                tax: 180,
                total: 2180,
            }
        );
    }

    #[test]
    fn tax_is_rounded_down_once_per_rate() {
        let items = [
            LineItem {
                tax_rate: TaxRate::Standard,
                description: String::from("item"),
                quantity: 1,
                unit_price: 105,
            },
            LineItem {
                tax_rate: TaxRate::Standard,
                description: String::from("item"),
                quantity: 1,
                unit_price: 105,
            },
        ];

        assert_eq!(
            calculate_totals(&items),
            Totals {
                subtotal: 210,
                tax: 21,
                total: 231,
            }
        );
    }

    #[test]
    fn no_items_gives_all_zeros() {
        assert_eq!(
            calculate_totals(&[]),
            Totals {
                subtotal: 0,
                tax: 0,
                total: 0,
            }
        );
    }
}
