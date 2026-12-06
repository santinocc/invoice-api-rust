//! The gRPC side of the service. The types in `proto` are generated from `proto/invoice.proto`.

use sqlx::PgPool;
use tokio::net::TcpListener;
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;
use tonic::{Request, Response, Status};

use crate::invoice::LineItem;
use crate::store::{self, StoreError, StoredInvoice};
use proto::invoice_service_server::{InvoiceService, InvoiceServiceServer};

pub mod proto {
    tonic::include_proto!("invoice.v1");
}

/// `GetInvoice` over gRPC: the same lookup as `GET /invoices/{id}`.
pub struct InvoiceGrpc {
    pool: PgPool,
}

impl InvoiceGrpc {
    pub fn new(pool: PgPool) -> InvoiceGrpc {
        InvoiceGrpc { pool }
    }
}

impl From<LineItem> for proto::LineItem {
    fn from(item: LineItem) -> proto::LineItem {
        proto::LineItem {
            description: item.description,
            quantity: item.quantity,
            unit_price: item.unit_price,
            tax_rate: item.tax_rate.percent(),
        }
    }
}

impl From<StoredInvoice> for proto::Invoice {
    fn from(stored: StoredInvoice) -> proto::Invoice {
        proto::Invoice {
            id: stored.id,
            vendor: stored.invoice.vendor,
            issue_date: stored.invoice.issue_date,
            due_date: stored.invoice.due_date,
            items: stored
                .invoice
                .items
                .into_iter()
                .map(proto::LineItem::from)
                .collect(),
            subtotal: stored.totals.subtotal,
            tax: stored.totals.tax,
            total: stored.totals.total,
        }
    }
}

/// A missing invoice is the caller's answer (`NOT_FOUND`, like the REST 404).
/// Anything else is our fault: the cause goes to the log, and the caller only learns that it failed.
fn status_from(error: StoreError) -> Status {
    match error {
        StoreError::NotFound => Status::not_found("invoice not found"),
        other => {
            eprintln!("{other}");
            Status::internal("could not load the invoice")
        }
    }
}

#[tonic::async_trait]
impl InvoiceService for InvoiceGrpc {
    async fn get_invoice(
        &self,
        request: Request<proto::GetInvoiceRequest>,
    ) -> Result<Response<proto::Invoice>, Status> {
        let id = request.into_inner().id;
        let stored = store::get_invoice(&self.pool, &id)
            .await
            .map_err(status_from)?;
        Ok(Response::new(proto::Invoice::from(stored)))
    }
}

/// Serves `service` until `shutdown` completes. Then it stops taking new connections
/// and waits for the calls already running to finish before it returns.
pub async fn serve(
    listener: TcpListener,
    service: InvoiceGrpc,
    shutdown: impl Future<Output = ()>,
) -> Result<(), tonic::transport::Error> {
    Server::builder()
        .add_service(InvoiceServiceServer::new(service))
        .serve_with_incoming_shutdown(TcpIncoming::from(listener), shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoice::{Invoice, TaxRate, Totals};
    use tonic::Code;

    fn stored() -> StoredInvoice {
        StoredInvoice {
            id: String::from("11111111-1111-1111-1111-111111111111"),
            invoice: Invoice {
                vendor: String::from("Acme"),
                issue_date: String::from("2026-11-01"),
                due_date: String::from("2026-11-30"),
                items: vec![
                    LineItem {
                        tax_rate: TaxRate::Reduced,
                        description: String::from("rice"),
                        quantity: 2,
                        unit_price: 540,
                    },
                    LineItem {
                        tax_rate: TaxRate::Standard,
                        description: String::from("paper"),
                        quantity: 1,
                        unit_price: 1000,
                    },
                ],
            },
            totals: Totals {
                subtotal: 2080,
                tax: 186,
                total: 2266,
            },
        }
    }

    #[test]
    fn a_stored_invoice_becomes_the_message_with_every_field_in_place() {
        let message = proto::Invoice::from(stored());

        assert_eq!(message.id, "11111111-1111-1111-1111-111111111111");
        assert_eq!(message.vendor, "Acme");
        assert_eq!(message.issue_date, "2026-11-01");
        assert_eq!(message.due_date, "2026-11-30");
        assert_eq!(
            (message.subtotal, message.tax, message.total),
            (2080, 186, 2266)
        );
        assert_eq!(
            message.items,
            vec![
                proto::LineItem {
                    description: String::from("rice"),
                    quantity: 2,
                    unit_price: 540,
                    tax_rate: 8,
                },
                proto::LineItem {
                    description: String::from("paper"),
                    quantity: 1,
                    unit_price: 1000,
                    tax_rate: 10,
                },
            ]
        );
    }

    #[test]
    fn a_missing_invoice_is_not_found() {
        let status = status_from(StoreError::NotFound);

        assert_eq!(status.code(), Code::NotFound);
        assert_eq!(status.message(), "invoice not found");
    }

    #[test]
    fn any_other_failure_is_internal_and_keeps_its_cause_to_itself() {
        let status = status_from(StoreError::BadData(String::from("tax rate 99")));

        assert_eq!(status.code(), Code::Internal);
        assert_eq!(status.message(), "could not load the invoice");
    }
}
