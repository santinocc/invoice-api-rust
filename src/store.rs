use crate::invoice::{Invoice, LineItem, TaxRate, Totals};
use crate::reconcile::InvoiceSummary;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::fmt;

#[derive(Debug)]
pub enum StoreError {
    NotFound,
    BadCursor,
    BadData(String),
    Database(sqlx::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotFound => write!(f, "not found"),
            StoreError::BadData(what) => write!(f, "bad data in the database: {what}"),
            StoreError::Database(error) => write!(f, "database error: {error}"),
            StoreError::BadCursor => write!(f, "bad cursor"),
        }
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> StoreError {
        StoreError::Database(error)
    }
}

/// What 'get_invoice' returns: the invoice as saved, with its id and its totals.
#[derive(Debug)]
pub struct StoredInvoice {
    pub id: String,
    pub invoice: Invoice,
    pub totals: Totals,
}

fn tax_rate_from_db(code: i16) -> Result<TaxRate, StoreError> {
    match code {
        8 => Ok(TaxRate::Reduced),
        10 => Ok(TaxRate::Standard),
        other => Err(StoreError::BadData(format!("tax rate {other}"))),
    }
}

/// Postgres code for "this text is not a valid value of the column's type", such as "inv_999" for a UUID.
const INVALID_TEXT_REPRESENTATION: &str = "22P02";

/// A malformed id means "no such invoice", not a server error.
fn lookup_error(error: sqlx::Error) -> StoreError {
    let bad_id = error
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == INVALID_TEXT_REPRESENTATION);
    if bad_id {
        StoreError::NotFound
    } else {
        StoreError::Database(error)
    }
}

#[tracing::instrument(name = "store.get_invoice", skip_all, fields(id = %id))]
pub async fn get_invoice(pool: &PgPool, id: &str) -> Result<StoredInvoice, StoreError> {
    let row = sqlx::query!(
        r#"SELECT id::text AS "id!", vendor, issue_date::text AS "issue_date!",
                  due_date::text AS "due_date!", subtotal, tax, total
                  FROM invoices
                  WHERE id = $1::text::uuid"#,
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(lookup_error)?
    .ok_or(StoreError::NotFound)?;

    let rows = sqlx::query!(
        "SELECT description, quantity, unit_price, tax_rate
         FROM invoice_items
         WHERE invoice_id = $1::text::uuid
         ORDER BY position",
        id,
    )
    .fetch_all(pool)
    .await?;

    let items = rows
        .into_iter()
        .map(|r| {
            Ok(LineItem {
                tax_rate: tax_rate_from_db(r.tax_rate)?,
                description: r.description,
                quantity: r.quantity,
                unit_price: r.unit_price,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;

    Ok(StoredInvoice {
        id: (row.id),
        invoice: Invoice {
            vendor: row.vendor,
            issue_date: row.issue_date,
            due_date: row.due_date,
            items,
        },
        totals: Totals {
            subtotal: row.subtotal,
            tax: row.tax,
            total: row.total,
        },
    })
}

#[tracing::instrument(name = "store.create_invoice", skip_all)]
pub async fn create_invoice(
    pool: &PgPool,
    invoice: &Invoice,
    totals: &Totals,
) -> Result<String, StoreError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query!(
        r#"INSERT INTO invoices (vendor, issue_date, due_date, subtotal, tax, total)
            VALUES ($1, $2::text::date, $3::text::date, $4, $5, $6)
            RETURNING id::text AS "id!""#,
        invoice.vendor,
        invoice.issue_date,
        invoice.due_date,
        totals.subtotal,
        totals.tax,
        totals.total,
    )
    .fetch_one(&mut *tx)
    .await?;

    for (position, item) in (0_i32..).zip(&invoice.items) {
        sqlx::query!(
            "INSERT INTO invoice_items (invoice_id, position, description, quantity, unit_price, tax_rate)
             VALUES ($1::text::uuid, $2, $3, $4, $5, $6::bigint::smallint)",
            row.id,
            position,
            item.description,
            item.quantity,
            item.unit_price,
            item.tax_rate.percent(),
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(row.id)
}

/// Which invoices to list. `after` is the (due date, id) of the last invoice of the previous page.
#[derive(Debug, Default)]
pub struct ListFilter {
    pub vendor: Option<String>,
    pub due_before: Option<String>,
    pub after: Option<(String, String)>,
    pub limit: i64,
}

/// An invoice as the list shows it: no items.
#[derive(Debug, PartialEq, sqlx::FromRow)]
pub struct InvoiceRow {
    pub id: String,
    pub vendor: String,
    pub issue_date: String,
    pub due_date: String,
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
}

#[tracing::instrument(name = "store.list_invoices", skip_all)]
pub async fn list_invoices(
    pool: &PgPool,
    filter: &ListFilter,
) -> Result<Vec<InvoiceRow>, StoreError> {
    let mut query = QueryBuilder::<Postgres>::new(
        "SELECT id::text AS id, vendor, issue_date::text AS issue_date, due_date::text AS due_date, \
               subtotal, tax, total FROM invoices WHERE true",
    );
    if let Some(vendor) = &filter.vendor {
        query.push(" AND vendor = ").push_bind(vendor);
    }
    if let Some(before) = &filter.due_before {
        query
            .push(" AND due_date < ")
            .push_bind(before)
            .push("::text::date");
    }
    if let Some((due_date, id)) = &filter.after {
        query.push(" AND (due_date, id) > (");
        query.push_bind(due_date).push("::text::date, ");
        query.push_bind(id).push("::text::uuid)");
    }
    query.push(" ORDER BY invoices.due_date, invoices.id LIMIT ");
    query.push_bind(filter.limit);

    query
        .build_query_as::<InvoiceRow>()
        .fetch_all(pool)
        .await
        .map_err(|error| match lookup_error(error) {
            StoreError::NotFound => StoreError::BadCursor,
            other => other,
        })
}

/// How many invoices are past their due date, and what they add up to.
/// "Past due" is decided by the database clock (`CURRENT_DATE`).
#[tracing::instrument(name = "store.overdue_totals", skip_all)]
pub async fn overdue_totals(pool: &PgPool) -> Result<(i64, i64), StoreError> {
    let row = sqlx::query!(
        r#"SELECT count(*) AS "count!", COALESCE(sum(total), 0)::bigint AS "total!"
           FROM invoices
           WHERE due_date < CURRENT_DATE"#
    )
    .fetch_one(pool)
    .await?;
    Ok((row.count, row.total))
}

/// The invoices whose total is one of `totals`, as the reconcile step needs them:
/// ordered by due date, then id. The whole slice travels as one array parameter.
#[tracing::instrument(name = "store.find_by_totals", skip_all)]
pub async fn find_by_totals(
    pool: &PgPool,
    totals: &[i64],
) -> Result<Vec<InvoiceSummary>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT id::text AS "id!", vendor, total
           FROM invoices
           WHERE total = ANY($1)
           ORDER BY invoices.due_date, invoices.id"#,
        totals,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| InvoiceSummary {
            id: row.id,
            vendor: row.vendor,
            total: row.total,
        })
        .collect())
}
