//! Transaction state: whether the user's session is in a transaction block, as the server
//! reports it.

/// Where the user's session stands with transactions, as the server reported it when it was
/// last ready for a query. Never guessed from the SQL that ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransactionState {
    /// No transaction block is open: each statement commits on its own.
    #[default]
    Idle,
    /// A transaction block is open; its changes are not committed yet.
    InTransaction,
    /// A statement failed in the open transaction block. Every statement but `ROLLBACK` (or
    /// `ROLLBACK TO SAVEPOINT`) now fails; `COMMIT` rolls back.
    Failed,
}

impl TransactionState {
    /// Whether a transaction block is open, failed or not: something to commit or roll back.
    pub fn is_open(self) -> bool {
        self != Self::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_idle_has_no_open_transaction() {
        assert!(!TransactionState::Idle.is_open());
        assert!(TransactionState::InTransaction.is_open());
        assert!(TransactionState::Failed.is_open());
        assert_eq!(TransactionState::default(), TransactionState::Idle);
    }
}
