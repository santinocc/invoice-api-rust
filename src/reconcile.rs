use std::collections::HashMap;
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
}
