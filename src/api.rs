use serde::Deserialize;

use crate::invoice::{Invoice, LineItem, TaxRate, ValidationError};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LineItemRequest {
    pub description: String,
    pub quantity: i32,
    pub unit_price: i64,
    pub tax_rate: i64,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InvoiceRequest {
    pub vendor: String,
    pub issue_date: String,
    pub due_date: String,
    pub items: Vec<LineItemRequest>,
}

impl TryFrom<LineItemRequest> for LineItem {
    type Error = ValidationError;

    fn try_from(request: LineItemRequest) -> Result<LineItem, ValidationError> {
        let tax_rate = match request.tax_rate {
            8 => TaxRate::Reduced,
            10 => TaxRate::Standard,
            _ => return Err(ValidationError::InvalidTaxRate),
        };
        Ok(LineItem {
            tax_rate,
            description: request.description,
            quantity: request.quantity,
            unit_price: request.unit_price,
        })
    }
}

impl TryFrom<InvoiceRequest> for Invoice {
    type Error = ValidationError;

    fn try_from(request: InvoiceRequest) -> Result<Invoice, ValidationError> {
        let items = request
            .items
            .into_iter()
            .map(LineItem::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Invoice {
            vendor: request.vendor,
            issue_date: request.issue_date,
            due_date: request.due_date,
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_request(tax_rate: i64) -> LineItemRequest {
        LineItemRequest {
            description: String::from("item"),
            quantity: 1,
            unit_price: 1000,
            tax_rate,
        }
    }

    #[test]
    fn rate_8_is_reduced_and_rate_10_is_standard() {
        let reduced = LineItem::try_from(item_request(8)).unwrap();
        let standard = LineItem::try_from(item_request(10)).unwrap();
        assert_eq!(reduced.tax_rate, TaxRate::Reduced);
        assert_eq!(standard.tax_rate, TaxRate::Standard);
    }

    #[test]
    fn rate_12_is_rejected() {
        assert_eq!(
            LineItem::try_from(item_request(12)),
            Err(ValidationError::InvalidTaxRate)
        );
    }

    #[test]
    fn a_bad_rate_in_the_second_item_rejects_the_invoice() {
        let request = InvoiceRequest {
            vendor: String::from("Acme"),
            items: vec![item_request(10), item_request(12)],
            ..InvoiceRequest::default()
        };
        assert_eq!(
            Invoice::try_from(request),
            Err(ValidationError::InvalidTaxRate)
        );
    }

    #[test]
    fn json_becomes_an_invoice() {
        let json = r#"{
            "vendor": "Acme",
            "issue_date": "2026-11-01",
            "due_date": "2026-11-30",
            "items": [ { "description": "pens", "quantity": 2, "unit_price": 150, "tax_rate": 10 } ] }"#;
        let request: InvoiceRequest = serde_json::from_str(json).unwrap();
        let invoice = Invoice::try_from(request).unwrap();
        assert_eq!(invoice.vendor, "Acme");
        assert_eq!(invoice.items.len(), 1);
        assert_eq!(invoice.validate(), Ok(()));
    }

    #[test]
    fn an_empty_json_object_fails_validation_not_parsing() {
        let request: InvoiceRequest = serde_json::from_str("{}").unwrap();
        let invoice = Invoice::try_from(request).unwrap();
        assert_eq!(invoice.validate(), Err(ValidationError::VendorRequired));
    }

    #[test]
    fn an_unknown_field_is_a_parse_error() {
        let result = serde_json::from_str::<InvoiceRequest>(r#" { "colour": "red" }"#);
        assert!(result.is_err());
    }
}
