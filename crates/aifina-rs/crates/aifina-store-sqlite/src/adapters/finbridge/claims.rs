use super::*;

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn link_group(
        &mut self,
        reference: &str,
        g: &aifina_ledger::domain::journal::sealed::SealedGroup,
        cursor: i64,
        version: i64,
    ) -> Result<()> {
        for entry in &g.identities {
            for line in &entry.line_ids {
                self.record_line(reference, line.as_str(), None, cursor, version)
                    .await?;
            }
        }
        Ok(())
    }
    pub(super) async fn lock_stream(&mut self, source: &service::Service) -> Result<String> {
        let stream = self.subscription(&source.binding()).await?;
        self.db.lock(self.scope.org_id.as_str(), &stream).await?;
        Ok(stream)
    }
    pub(super) async fn claim<'a>(
        &mut self,
        refs: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        let owner = &self.scope.org_id;
        let mut keys: Vec<_> = refs
            .into_iter()
            .map(|reference| format!("{owner}:finbridge:fact:{reference}"))
            .collect();
        keys.sort();
        keys.dedup();
        self.db.serialize(&keys).await
    }
}
