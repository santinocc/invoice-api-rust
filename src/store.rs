use crate::invoice::{Invoice, Totals};
use sqlx::PgPool;
use std::fmt;

#[derive(Debug)]
pub enum StoreError {
    Database(sqlx::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Database(error) => write!(f, "database error: {error}"),
        }
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> StoreError {
        StoreError::Database(error)
    }
}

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
