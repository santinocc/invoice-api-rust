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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_is_quantity_times_unit_price() {
        let item = LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("example"),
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
            description: String::from("example"),
            quantity: 2,
            unit_price: 0,
        };

        assert_eq!(item.amount(), 0);
    }
}
