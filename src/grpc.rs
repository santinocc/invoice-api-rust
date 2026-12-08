//! The gRPC side of the service. The types in `proto` are generated from `proto/invoice.proto`.

use sqlx::PgPool;
use tokio::net::TcpListener;
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;
use tonic::{Code, Request, Response, Status};

use crate::auth::{Denied, Role, Tokens};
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
            tracing::error!(error = %other, "could not load an invoice");
            Status::internal("could not load the invoice")
        }
    }
}

#[tonic::async_trait]
impl InvoiceService for InvoiceGrpc {
    #[tracing::instrument(name = "grpc.get_invoice", skip_all)]
    async fn get_invoice(
        &self,
        request: Request<proto::GetInvoiceRequest>,
    ) -> Result<Response<proto::Invoice>, Status> {
        let id = request.into_inner().id;
        let result = store::get_invoice(&self.pool, &id)
            .await
            .map_err(status_from)
            .map(|stored| Response::new(proto::Invoice::from(stored)));
        count_call(match &result {
            Ok(_) => Code::Ok,
            Err(status) => status.code(),
        });
        result
    }
}

/// The name of a status code as it is written in the metric. Codes this service never
/// answers with are filed together, so the number of series stays small.
fn code_label(code: Code) -> &'static str {
    match code {
        Code::Ok => "OK",
        Code::NotFound => "NOT_FOUND",
        Code::Internal => "INTERNAL",
        Code::Unauthenticated => "UNAUTHENTICATED",
        Code::PermissionDenied => "PERMISSION_DENIED",
        _ => "OTHER",
    }
}

fn count_call(code: Code) {
    metrics::counter!("grpc_requests_total", "code" => code_label(code)).increment(1);
}

impl From<Denied> for Status {
    fn from(denied: Denied) -> Status {
        match denied {
            Denied::Forbidden => Status::permission_denied(denied.message()),
            other => Status::unauthenticated(other.message()),
        }
    }
}

/// Runs before every call. With auth on, the `authorization` metadata must carry a
/// valid token; every role may call `GetInvoice`, so the lowest role is enough.
fn check_token(
    tokens: Option<Tokens>,
) -> impl FnMut(Request<()>) -> Result<Request<()>, Status> + Clone {
    move |request| {
        if let Some(tokens) = &tokens {
            let header = request
                .metadata()
                .get("authorization")
                .and_then(|value| value.to_str().ok());
            if let Err(denied) = tokens.check(header, Role::Reader) {
                let status = Status::from(denied);
                count_call(status.code());
                return Err(status);
            }
        }
        Ok(request)
    }
}

/// Serves `service` until `shutdown` completes. Then it stops taking new connections
/// and waits for the calls already running to finish before it returns.
pub async fn serve(
    listener: TcpListener,
    service: InvoiceGrpc,
    tokens: Option<Tokens>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), tonic::transport::Error> {
    Server::builder()
        .add_service(InvoiceServiceServer::with_interceptor(
            service,
            check_token(tokens),
        ))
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

    #[test]
    fn a_denial_maps_to_the_matching_grpc_code() {
        for (denied, code) in [
            (Denied::Missing, Code::Unauthenticated),
            (Denied::Expired, Code::Unauthenticated),
            (Denied::Invalid, Code::Unauthenticated),
            (Denied::Forbidden, Code::PermissionDenied),
        ] {
            let message = denied.message();
            let status = Status::from(denied);
            assert_eq!(status.code(), code);
            assert_eq!(status.message(), message);
        }
    }

    fn call_with(header: Option<&str>, tokens: Option<Tokens>) -> Result<(), Status> {
        let mut request = Request::new(());
        if let Some(value) = header {
            request
                .metadata_mut()
                .insert("authorization", value.parse().unwrap());
        }
        check_token(tokens)(request).map(|_| ())
    }

    #[test]
    fn the_interceptor_checks_the_authorization_metadata() {
        let tokens = Tokens::new("0123456789abcdef0123456789abcdef").unwrap();
        let good = format!("Bearer {}", tokens.issue("ana", Role::Reader, 60));

        assert!(call_with(Some(&good), Some(tokens.clone())).is_ok());
        let missing = call_with(None, Some(tokens.clone())).unwrap_err();
        assert_eq!(missing.code(), Code::Unauthenticated);
        let bad = call_with(Some("Bearer nonsense"), Some(tokens)).unwrap_err();
        assert_eq!(bad.message(), "invalid token");
    }

    #[test]
    fn with_auth_off_the_interceptor_lets_everything_through() {
        assert!(call_with(None, None).is_ok());
    }

    #[test]
    fn the_codes_the_service_answers_with_have_their_own_label() {
        assert_eq!(code_label(Code::Ok), "OK");
        assert_eq!(code_label(Code::NotFound), "NOT_FOUND");
        assert_eq!(code_label(Code::Internal), "INTERNAL");
        assert_eq!(code_label(Code::Unauthenticated), "UNAUTHENTICATED");
        assert_eq!(code_label(Code::PermissionDenied), "PERMISSION_DENIED");
    }

    #[test]
    fn any_other_code_is_filed_as_other() {
        assert_eq!(code_label(Code::Aborted), "OTHER");
        assert_eq!(code_label(Code::Unavailable), "OTHER");
    }
}
