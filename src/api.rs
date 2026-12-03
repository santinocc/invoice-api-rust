use serde::{Deserialize, Serialize};

use crate::invoice::{Invoice, LineItem, TaxRate, Totals, ValidationError};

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

#[derive(Serialize)]
pub struct LineItemResponse {
    pub description: String,
    pub quantity: i32,
    pub unit_price: i64,
    pub tax_rate: i64,
}

#[derive(Serialize)]
pub struct InvoiceResponse {
    pub id: String,
    pub vendor: String,
    pub issue_date: String,
    pub due_date: String,
    pub items: Vec<LineItemResponse>,
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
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

impl InvoiceResponse {
    pub fn new(id: String, invoice: &Invoice, totals: &Totals) -> InvoiceResponse {
        let items = invoice
            .items
            .iter()
            .map(|i| LineItemResponse {
                description: i.description.clone(),
                quantity: i.quantity,
                unit_price: i.unit_price,
                tax_rate: i.tax_rate.percent(),
            })
            .collect();
        InvoiceResponse {
            id,
            vendor: invoice.vendor.clone(),
            issue_date: invoice.issue_date.clone(),
            due_date: invoice.due_date.clone(),
            items,
            subtotal: totals.subtotal,
            tax: totals.tax,
            total: totals.total,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::invoice::calculate_totals;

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

    #[test]
    fn a_response_has_the_go_shape() {
        let invoice = Invoice {
            vendor: String::from("Acme"),
            issue_date: String::from("2026-11-01"),
            due_date: String::from("2026-11-30"),
            items: vec![LineItem {
                tax_rate: TaxRate::Standard,
                description: String::from("pens"),
                quantity: 2,
                unit_price: 150,
            }],
        };
        let totals = calculate_totals(&invoice.items);

        let response = InvoiceResponse::new(String::from("inv-1"), &invoice, &totals);

        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": "inv-1",
                "vendor": "Acme",
                "issue_date": "2026-11-01",
                "due_date": "2026-11-30",
                "items": [
                    { "description": "pens", "quantity": 2, "unit_price": 150, "tax_rate": 10 }
                ],
                "subtotal": 300,
                "tax": 30,
                "total": 330
            })
        );
    }
}
