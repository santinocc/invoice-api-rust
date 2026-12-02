use std::fmt;
use time::Date;
use time::macros::format_description;

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let message = match self {
            ValidationError::VendorRequired => "vendor is required",
            ValidationError::NoItems => "at least one item is required",
            ValidationError::InvalidQuantity => "item quantity must be positive",
            ValidationError::InvalidUnitPrice => "item unit_price cannot be negative",
            ValidationError::InvalidIssueDate => "issue_date must be YYYY-MM-DD",
            ValidationError::InvalidDueDate => "due_date must be YYYY-MM-DD",
            ValidationError::DueBeforeIssue => "due_date is before issue_date",
            ValidationError::InvalidTaxRate => "item tax_rate must be 8 or 10",
        };
        write!(f, "{message}")
    }
}

pub fn parse_day(text: &str) -> Option<Date> {
    let format = format_description!("[year]-[month]-[day]");
    Date::parse(text, &format).ok()
}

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

#[derive(Debug, PartialEq)]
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

#[derive(Debug, PartialEq)]
pub struct Invoice {
    pub vendor: String,
    pub issue_date: String,
    pub due_date: String,
    pub items: Vec<LineItem>,
}

#[derive(Debug, PartialEq)]
pub enum ValidationError {
    VendorRequired,
    NoItems,
    InvalidQuantity,
    InvalidUnitPrice,
    InvalidIssueDate,
    InvalidDueDate,
    DueBeforeIssue,
    InvalidTaxRate,
}

impl Invoice {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.vendor.is_empty() {
            return Err(ValidationError::VendorRequired);
        }
        let Some(issue) = parse_day(&self.issue_date) else {
            return Err(ValidationError::InvalidIssueDate);
        };
        let Some(due) = parse_day(&self.due_date) else {
            return Err(ValidationError::InvalidDueDate);
        };
        if due < issue {
            return Err(ValidationError::DueBeforeIssue);
        }
        if self.items.is_empty() {
            return Err(ValidationError::NoItems);
        }
        for item in &self.items {
            if item.quantity <= 0 {
                return Err(ValidationError::InvalidQuantity);
            }
            if item.unit_price < 0 {
                return Err(ValidationError::InvalidUnitPrice);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_item(quantity: i32, unit_price: i64) -> LineItem {
        LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("item"),
            quantity,
            unit_price,
        }
    }

    fn valid_invoice(vendor: &str, items: Vec<LineItem>) -> Invoice {
        Invoice {
            vendor: String::from(vendor),
            issue_date: String::from("2026-11-01"),
            due_date: String::from("2026-11-30"),
            items,
        }
    }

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

    #[test]
    fn a_valid_invoice_is_ok() {
        let invoice = valid_invoice("Acme", vec![line_item(1, 1000)]);
        assert_eq!(invoice.validate(), Ok(()));
    }

    #[test]
    fn vendor_is_required() {
        let invoice = valid_invoice("", vec![line_item(1, 1000)]);
        assert_eq!(invoice.validate(), Err(ValidationError::VendorRequired));
    }

    #[test]
    fn no_items_is_rejected() {
        let invoice = valid_invoice("Acme", vec![]);
        assert_eq!(invoice.validate(), Err(ValidationError::NoItems));
    }

    #[test]
    fn quantity_zero_is_rejected() {
        let invoice = valid_invoice("Acme", vec![line_item(0, 1000)]);
        assert_eq!(invoice.validate(), Err(ValidationError::InvalidQuantity));
    }

    #[test]
    fn negative_price_is_rejected() {
        let invoice = valid_invoice("Acme", vec![line_item(1, -5)]);
        assert_eq!(invoice.validate(), Err(ValidationError::InvalidUnitPrice));
    }

    #[test]
    fn vendor_required_message() {
        assert_eq!(
            ValidationError::VendorRequired.to_string(),
            "vendor is required"
        );
    }

    #[test]
    fn no_items_message() {
        assert_eq!(
            ValidationError::NoItems.to_string(),
            "at least one item is required"
        );
    }

    #[test]
    fn invalid_quantity_message() {
        assert_eq!(
            ValidationError::InvalidQuantity.to_string(),
            "item quantity must be positive"
        );
    }

    #[test]
    fn invalid_unit_price_message() {
        assert_eq!(
            ValidationError::InvalidUnitPrice.to_string(),
            "item unit_price cannot be negative"
        );
    }

    #[test]
    fn a_valid_day_is_parsed() {
        assert!(parse_day("2026-11-28").is_some());
    }

    #[test]
    fn a_day_without_zero_padding_is_rejected() {
        assert!(parse_day("2026-2-3").is_none());
    }

    #[test]
    fn non_existing_date_is_rejected() {
        assert!(parse_day("2026-02-30").is_none());
    }

    #[test]
    fn issue_date_must_be_a_real_date() {
        let mut invoice = valid_invoice("Acme", vec![line_item(1, 1000)]);
        invoice.issue_date = String::from("2026-2-3");
        assert_eq!(invoice.validate(), Err(ValidationError::InvalidIssueDate));
    }

    #[test]
    fn due_date_is_invalid() {
        let mut invoice = valid_invoice("Acme", vec![line_item(1, 1000)]);
        invoice.due_date = String::from("tomorrow");
        assert_eq!(invoice.validate(), Err(ValidationError::InvalidDueDate));
    }

    #[test]
    fn due_date_cannot_be_before_issue_date() {
        let mut invoice = valid_invoice("Acme", vec![line_item(1, 1000)]);
        invoice.due_date = String::from("2026-10-31");
        assert_eq!(invoice.validate(), Err(ValidationError::DueBeforeIssue));
    }

    #[test]
    fn same_day_is_allowed() {
        let mut invoice = valid_invoice("Acme", vec![line_item(1, 1000)]);
        invoice.due_date = String::from("2026-11-01");
        assert_eq!(invoice.validate(), Ok(()));
    }

    #[test]
    fn date_errors_are_reported_before_item_errors() {
        let mut invoice = valid_invoice("Acme", vec![]);
        invoice.issue_date = String::from("tomorrow");
        assert_eq!(invoice.validate(), Err(ValidationError::InvalidIssueDate));
    }

    #[test]
    fn invalid_tax_rate_message() {
        assert_eq!(
            ValidationError::InvalidTaxRate.to_string(),
            "item tax_rate must be 8 or 10"
        );
    }
}
