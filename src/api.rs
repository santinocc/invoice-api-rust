use std::fmt;

use serde::{Deserialize, Serialize};

use crate::cursor;
use crate::invoice::{Invoice, LineItem, TaxRate, Totals, ValidationError, parse_day};
use crate::store::{InvoiceRow, ListFilter};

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

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 100;

/// The raw query string of GET /invoices. Every value is optional text; we check it ourselves.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    pub vendor: Option<String>,
    pub due_before: Option<String>,
    pub limit: Option<String>,
    pub cursor: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum ListQueryError {
    LimitNotANumber,
    LimitOutOfRange,
    BadDueBefore,
    InvalidCursor,
    BadCursor,
}

impl fmt::Display for ListQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListQueryError::LimitNotANumber => write!(f, "limit must be a whole number"),
            ListQueryError::LimitOutOfRange => {
                write!(f, "invalid filter: limit must be between 1 and {MAX_LIMIT}")
            }
            ListQueryError::BadDueBefore => write!(
                f,
                "invalid filter: due_before must be a date like 2026-12-31"
            ),
            ListQueryError::InvalidCursor => write!(f, "invalid cursor"),
            ListQueryError::BadCursor => write!(f, "invalid filter: bad cursor"),
        }
    }
}

/// `?vendor=` (empty) means the same as not sending it.
fn given(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

impl TryFrom<ListQuery> for ListFilter {
    type Error = ListQueryError;

    fn try_from(query: ListQuery) -> Result<ListFilter, ListQueryError> {
        let limit = match given(query.limit) {
            None => DEFAULT_LIMIT,
            Some(text) => text
                .parse::<i64>()
                .map_err(|_| ListQueryError::LimitNotANumber)?,
        };

        let after = match given(query.cursor) {
            None => None,
            Some(text) => {
                let cursor = cursor::decode(&text).map_err(|_| ListQueryError::InvalidCursor)?;
                Some((cursor.due_date, cursor.id))
            }
        };

        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ListQueryError::LimitOutOfRange);
        }

        let due_before = given(query.due_before);
        if due_before
            .as_deref()
            .is_some_and(|day| parse_day(day).is_none())
        {
            return Err(ListQueryError::BadDueBefore);
        }

        if after
            .as_ref()
            .is_some_and(|(due_date, _)| parse_day(due_date).is_none())
        {
            return Err(ListQueryError::BadCursor);
        }

        Ok(ListFilter {
            vendor: given(query.vendor),
            due_before,
            after,
            limit,
        })
    }
}

/// An invoice as the list shows it: the same fields as the full invoice, without `items`.
#[derive(Serialize)]
pub struct InvoiceSummaryResponse {
    pub id: String,
    pub vendor: String,
    pub issue_date: String,
    pub due_date: String,
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
}

impl From<InvoiceRow> for InvoiceSummaryResponse {
    fn from(row: InvoiceRow) -> InvoiceSummaryResponse {
        InvoiceSummaryResponse {
            id: row.id,
            vendor: row.vendor,
            issue_date: row.issue_date,
            due_date: row.due_date,
            subtotal: row.subtotal,
            tax: row.tax,
            total: row.total,
        }
    }
}

/// The body of GET /invoices. `next_cursor` is left out on the last page.
#[derive(Serialize)]
pub struct ListResponse {
    pub invoices: Vec<InvoiceSummaryResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl ListResponse {
    /// `rows` was fetched with one row more than the page size `limit`.
    /// If that extra row is there, there is a next page: drop it and point the cursor at the last row kept.
    pub fn new(mut rows: Vec<InvoiceRow>, limit: i64) -> ListResponse {
        let limit = limit as usize; // ListFilter::try_from keeps it between 1 and 100
        let mut next_cursor = None;
        if rows.len() > limit {
            rows.truncate(limit);
            next_cursor = rows.last().map(|last| {
                cursor::encode(&cursor::Cursor {
                    due_date: last.due_date.clone(),
                    id: last.id.clone(),
                })
            });
        }
        ListResponse {
            invoices: rows.into_iter().map(InvoiceSummaryResponse::from).collect(),
            next_cursor,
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

    fn list_query(vendor: &str, due_before: &str, limit: &str, cursor: &str) -> ListQuery {
        let some = |text: &str| Some(text.to_string());
        ListQuery {
            vendor: some(vendor),
            due_before: some(due_before),
            limit: some(limit),
            cursor: some(cursor),
        }
    }

    #[test]
    fn a_list_query_with_nothing_given_means_the_defaults() {
        let filter = ListFilter::try_from(ListQuery::default()).unwrap();

        assert_eq!(filter.vendor, None);
        assert_eq!(filter.due_before, None);
        assert_eq!(filter.after, None);
        assert_eq!(filter.limit, 20);
    }

    #[test]
    fn empty_list_values_count_as_not_given() {
        let filter = ListFilter::try_from(list_query("", "", "", "")).unwrap();

        assert_eq!(filter.vendor, None);
        assert_eq!(filter.due_before, None);
        assert_eq!(filter.after, None);
        assert_eq!(filter.limit, 20);
    }

    #[test]
    fn given_list_values_are_kept() {
        let text = cursor::encode(&cursor::Cursor {
            due_date: String::from("2026-11-30"),
            id: String::from("abc"),
        });

        let filter = ListFilter::try_from(list_query("Acme", "2026-12-31", "5", &text)).unwrap();

        assert_eq!(filter.vendor.as_deref(), Some("Acme"));
        assert_eq!(filter.due_before.as_deref(), Some("2026-12-31"));
        assert_eq!(
            filter.after,
            Some((String::from("2026-11-30"), String::from("abc")))
        );
        assert_eq!(filter.limit, 5);
    }

    #[test]
    fn the_limit_may_be_1_or_100_but_not_0_or_101() {
        for (limit, ok) in [("1", true), ("100", true), ("0", false), ("101", false)] {
            let result = ListFilter::try_from(list_query("", "", limit, ""));

            assert_eq!(result.is_ok(), ok, "limit {limit}");
        }
    }

    #[test]
    fn bad_list_values_give_the_go_messages() {
        let someday = cursor::encode(&cursor::Cursor {
            due_date: String::from("someday"),
            id: String::from("abc"),
        });
        let cases = [
            (
                list_query("", "", "abc", ""),
                "limit must be a whole number",
            ),
            (
                list_query("", "", "0", ""),
                "invalid filter: limit must be between 1 and 100",
            ),
            (
                list_query("", "next-week", "", ""),
                "invalid filter: due_before must be a date like 2026-12-31",
            ),
            (list_query("", "", "", "!!!"), "invalid cursor"),
            (
                list_query("", "", "", &someday),
                "invalid filter: bad cursor",
            ),
        ];

        for (query, message) in cases {
            let error = ListFilter::try_from(query).unwrap_err();

            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn with_several_bad_values_the_first_check_of_the_go_service_wins() {
        let someday = cursor::encode(&cursor::Cursor {
            due_date: String::from("someday"),
            id: String::from("abc"),
        });
        let cases = [
            (
                list_query("", "x", "abc", "!!!"),
                "limit must be a whole number",
            ),
            (list_query("", "x", "0", "!!!"), "invalid cursor"),
            (
                list_query("", "x", "0", &someday),
                "invalid filter: limit must be between 1 and 100",
            ),
            (
                list_query("", "x", "", &someday),
                "invalid filter: due_before must be a date like 2026-12-31",
            ),
        ];

        for (query, message) in cases {
            let error = ListFilter::try_from(query).unwrap_err();

            assert_eq!(error.to_string(), message);
        }
    }

    fn row(id: &str, due_date: &str) -> InvoiceRow {
        InvoiceRow {
            id: String::from(id),
            vendor: String::from("Acme"),
            issue_date: String::from("2026-11-01"),
            due_date: String::from(due_date),
            subtotal: 100,
            tax: 10,
            total: 110,
        }
    }

    #[test]
    fn a_short_page_has_no_next_cursor() {
        let rows = vec![row("a", "2026-11-30"), row("b", "2026-12-01")];

        let response = ListResponse::new(rows, 2);

        assert_eq!(response.invoices.len(), 2);
        assert_eq!(response.next_cursor, None);
    }

    #[test]
    fn an_extra_row_means_a_next_page_pointing_at_the_last_row_kept() {
        let rows = vec![
            row("a", "2026-11-30"),
            row("b", "2026-12-01"),
            row("c", "2026-12-02"),
        ];

        let response = ListResponse::new(rows, 2);

        assert_eq!(response.invoices.len(), 2);
        let next = cursor::decode(&response.next_cursor.unwrap()).unwrap();
        assert_eq!(next.due_date, "2026-12-01");
        assert_eq!(next.id, "b");
    }

    #[test]
    fn the_json_has_an_empty_list_and_no_cursor_when_nothing_matches() {
        let response = ListResponse::new(Vec::new(), 20);

        let json = serde_json::to_value(&response).unwrap();

        assert_eq!(json, serde_json::json!({ "invoices": [] }));
    }

    #[test]
    fn a_summary_has_no_items_key() {
        let response = ListResponse::new(vec![row("a", "2026-11-30")], 20);

        let json = serde_json::to_value(&response).unwrap();

        assert_eq!(
            json["invoices"][0],
            serde_json::json!({
                "id": "a", "vendor": "Acme", "issue_date": "2026-11-01",
                "due_date": "2026-11-30", "subtotal": 100, "tax": 10, "total": 110
            })
        );
    }
}
