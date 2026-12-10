//! Unified `PayrollRepo` port in `configs/payroll` backed by `aifina-ports`.

pub use aifina_ports::ports::payroll::{
    AsyncRepoAdapter, DynAsyncPayrollRepo, DynSyncPayrollRepo, FiscalYearPayrollRow,
    HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord, HrStaffingSlotRecord,
    PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting, SyncRepoAdapter, VerifiedNpdReceiptRecord,
};
