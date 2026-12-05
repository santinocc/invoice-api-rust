use crate::invoice::parse_day;
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const MAX_TRANSACTIONS: usize = 1000;

#[derive(Debug, PartialEq)]
pub enum TransactionError {
    WrongCount,
    IdRequired { index: usize },
    DuplicatedId { index: usize, id: String },
    AmountNotPositive { index: usize },
    InvalidDate { index: usize },
}

impl fmt::Display for TransactionError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            TransactionError::WrongCount => {
                write!(f, "send between 1 and {MAX_TRANSACTIONS} transactions")
            }
            TransactionError::IdRequired { index } => {
                write!(f, "transaction {index}: id is required")
            }
            TransactionError::DuplicatedId { index, id } => {
                write!(f, "transaction {index}: duplicate id {id:?}")
            }
            TransactionError::AmountNotPositive { index } => {
                write!(f, "transaction {index}: amount must be above 0")
            }
            TransactionError::InvalidDate { index } => {
                write!(f, "transaction {index}: date must look like 2026-11-28")
            }
        }
    }
}

// TYPES
pub struct Transaction {
    pub id: String,
    pub date: String,
    pub amount: i64,
    pub payer: String,
}

pub struct InvoiceSummary {
    pub id: String,
    pub vendor: String,
    pub total: i64,
}

#[derive(Debug, PartialEq)]
pub struct Match {
    pub transaction_id: String,
    pub invoice_id: String,
}

#[derive(Debug, PartialEq)]
pub struct Ambiguity {
    pub transaction_id: String,
    pub invoice_ids: Vec<String>,
}

#[derive(Debug, PartialEq, Default)]
pub struct ReconcileResult {
    pub matched: Vec<Match>,
    pub ambiguous: Vec<Ambiguity>,
    pub unmatched: Vec<String>,
}

// FUNCTION
pub fn suggest(transactions: &[Transaction], invoices: &[InvoiceSummary]) -> ReconcileResult {
    let mut by_total: HashMap<i64, Vec<&InvoiceSummary>> = HashMap::new();
    for invoice in invoices {
        by_total.entry(invoice.total).or_default().push(invoice);
    }

    let mut candidates_of: Vec<Vec<&InvoiceSummary>> = Vec::new();
    let mut claims: HashMap<&str, usize> = HashMap::new();

    // Pass 1: gather each transaction's candidates and count the claims.
    for transaction in transactions {
        let mut candidates = by_total
            .get(&transaction.amount)
            .cloned()
            .unwrap_or_default();
        if candidates.len() > 1 {
            let same_vendor: Vec<&InvoiceSummary> = candidates
                .iter()
                .copied()
                .filter(|invoice| invoice.vendor == transaction.payer)
                .collect();
            if !same_vendor.is_empty() {
                candidates = same_vendor;
            }
        }
        if candidates.len() == 1 {
            *claims.entry(candidates[0].id.as_str()).or_insert(0) += 1;
        }
        candidates_of.push(candidates);
    }

    // Pass 2: decide, now that every claim is known.
    let mut result = ReconcileResult::default();
    for (transaction, candidates) in transactions.iter().zip(&candidates_of) {
        match candidates.len() {
            0 => result.unmatched.push(transaction.id.clone()),
            1 => {
                let invoice = candidates[0];
                if claims[invoice.id.as_str()] > 1 {
                    result.ambiguous.push(Ambiguity {
                        transaction_id: transaction.id.clone(),
                        invoice_ids: vec![invoice.id.clone()],
                    });
                } else {
                    result.matched.push(Match {
                        transaction_id: transaction.id.clone(),
                        invoice_id: invoice.id.clone(),
                    });
                }
            }
            _ => {
                let ids = candidates
                    .iter()
                    .map(|invoice| invoice.id.clone())
                    .collect();
                result.ambiguous.push(Ambiguity {
                    transaction_id: transaction.id.clone(),
                    invoice_ids: ids,
                });
            }
        }
    }
    result
}

pub fn validate_transactions(transactions: &[Transaction]) -> Result<(), TransactionError> {
    if transactions.is_empty() || transactions.len() > MAX_TRANSACTIONS {
        return Err(TransactionError::WrongCount);
    }

    let mut seen: HashSet<&str> = HashSet::new();
    for (index, transaction) in transactions.iter().enumerate() {
        if transaction.id.is_empty() {
            return Err(TransactionError::IdRequired { index });
        }
        if !seen.insert(transaction.id.as_str()) {
            return Err(TransactionError::DuplicatedId {
                index,
                id: transaction.id.clone(),
            });
        }
        if transaction.amount <= 0 {
            return Err(TransactionError::AmountNotPositive { index });
        }
        if parse_day(&transaction.date).is_none() {
            return Err(TransactionError::InvalidDate { index });
        }
    }
    Ok(())
}

/// Each amount once, in the order first seen: a statement may hold hundreds of equal payments.
pub fn distinct_amounts(transactions: &[Transaction]) -> Vec<i64> {
    let mut seen = HashSet::new();
    transactions
        .iter()
        .map(|transaction| transaction.amount)
        .filter(|amount| seen.insert(*amount))
        .collect()
}

// TESTS
#[cfg(test)]
mod tests {
    use super::*;

    fn transaction(id: &str, payer: &str, amount: i64) -> Transaction {
        Transaction {
            id: String::from(id),
            date: String::from("2026-11-28"),
            amount,
            payer: String::from(payer),
        }
    }

    fn summary(id: &str, vendor: &str, total: i64) -> InvoiceSummary {
        InvoiceSummary {
            id: String::from(id),
            vendor: String::from(vendor),
            total,
        }
    }

    #[test]
    fn no_invoice_with_that_total_gives_unmatched() {
        let result = suggest(
            &[transaction("t1", "Aki", 900)],
            &[summary("s1", "Aki", 500)],
        );
        assert_eq!(result.unmatched, vec![String::from("t1")]);
    }

    #[test]
    fn one_invoice_with_total_gives_matched() {
        let result = suggest(
            &[transaction("t1", "Aki", 500)],
            &[summary("s1", "Aki", 500)],
        );
        assert_eq!(
            result.matched,
            vec![Match {
                transaction_id: String::from("t1"),
                invoice_id: String::from("s1")
            }]
        );
    }

    #[test]
    fn payer_picks_between_two_invoices_with_the_same_total() {
        let result = suggest(
            &[transaction("t1", "Carla", 500)],
            &[summary("s1", "Aki", 500), summary("s2", "Carla", 500)],
        );
        assert_eq!(
            result.matched,
            vec![Match {
                transaction_id: String::from("t1"),
                invoice_id: String::from("s2")
            }]
        );
    }

    #[test]
    fn two_invoices_and_no_vendor_equal_to_the_payer_gives_ambiguous() {
        let result = suggest(
            &[transaction("t1", "Carla", 500)],
            &[summary("s1", "Aki", 500), summary("s2", "Ben", 500)],
        );
        assert_eq!(
            result.ambiguous,
            vec![Ambiguity {
                transaction_id: String::from("t1"),
                invoice_ids: vec![String::from("s1"), String::from("s2")],
            }]
        );
    }

    #[test]
    fn two_transactions_claiming_same_invoice_both_ambiguous() {
        let result = suggest(
            &[transaction("t1", "Aki", 500), transaction("t2", "Aki", 500)],
            &[summary("s1", "Aki", 500)],
        );
        assert!(result.matched.is_empty());
        assert_eq!(result.ambiguous.len(), 2);
    }

    #[test]
    fn a_duplicate_id_reports_its_position() {
        let transactions = [
            transaction("t1", "Aki", 600),
            transaction("t2", "Carla", 200),
            transaction("t1", "Aki", 300),
        ];
        assert_eq!(
            validate_transactions(&transactions),
            Err(TransactionError::DuplicatedId {
                index: 2,
                id: String::from("t1")
            })
        );
    }

    #[test]
    fn more_than_1000_transactions_is_the_wrong_count() {
        let transactions: Vec<Transaction> = (0..1001)
            .map(|i| transaction(&i.to_string(), "Aki", 500))
            .collect();
        assert_eq!(
            validate_transactions(&transactions),
            Err(TransactionError::WrongCount)
        );
    }

    #[test]
    fn exactly_1000_transactions_is_accepted() {
        let transactions: Vec<Transaction> = (0..1000)
            .map(|i| transaction(&i.to_string(), "Aki", 500))
            .collect();
        assert_eq!(validate_transactions(&transactions), Ok(()));
    }

    #[test]
    fn id_required() {
        let transactions = [transaction("", "Aki", 600)];
        assert_eq!(
            validate_transactions(&transactions),
            Err(TransactionError::IdRequired { index: 0 })
        );
    }

    #[test]
    fn amount_not_positive() {
        let transactions = [transaction("t1", "Aki", -600)];
        assert_eq!(
            validate_transactions(&transactions),
            Err(TransactionError::AmountNotPositive { index: 0 })
        );
    }

    #[test]
    fn invalid_date() {
        let mut bad = transaction("t1", "Aki", 600);
        bad.date = String::from("2026-13-13");
        let transactions = [bad];
        assert_eq!(
            validate_transactions(&transactions),
            Err(TransactionError::InvalidDate { index: 0 })
        );
    }

    #[test]
    fn a_valid_list_is_ok() {
        let transactions = [transaction("t1", "Aki", 600), transaction("t2", "Ben", 200)];
        assert_eq!(validate_transactions(&transactions), Ok(()));
    }

    #[test]
    fn wrong_count_message() {
        assert_eq!(
            TransactionError::WrongCount.to_string(),
            "send between 1 and 1000 transactions"
        );
    }

    #[test]
    fn id_required_message() {
        assert_eq!(
            TransactionError::IdRequired { index: 3 }.to_string(),
            "transaction 3: id is required"
        );
    }

    #[test]
    fn duplicated_id_message_quotes_the_id() {
        let error = TransactionError::DuplicatedId {
            index: 2,
            id: String::from("t1"),
        };
        assert_eq!(error.to_string(), "transaction 2: duplicate id \"t1\"");
    }

    #[test]
    fn amount_not_positive_message() {
        assert_eq!(
            TransactionError::AmountNotPositive { index: 1 }.to_string(),
            "transaction 1: amount must be above 0"
        );
    }

    #[test]
    fn invalid_date_message() {
        assert_eq!(
            TransactionError::InvalidDate { index: 0 }.to_string(),
            "transaction 0: date must look like 2026-11-28"
        );
    }

    #[test]
    fn distinct_amounts_keeps_the_first_of_each_in_order() {
        let transactions = [
            transaction("tx_1", "A", 500),
            transaction("tx_2", "B", 200),
            transaction("tx_3", "C", 500),
            transaction("tx_4", "D", 100),
            transaction("tx_5", "E", 200),
        ];

        assert_eq!(distinct_amounts(&transactions), [500, 200, 100]);
        assert!(distinct_amounts(&[]).is_empty());
    }
}
