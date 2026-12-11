/// Selects registered connector profiles by exact, opaque provider code.
pub struct BankConnectorRouter<'a, P> {
    profiles: &'a [(&'a str, P)],
}

impl<'a, P> BankConnectorRouter<'a, P> {
    /// Binds the router to a pack's profile registry.
    pub const fn new(profiles: &'a [(&'a str, P)]) -> Self {
        Self { profiles }
    }

    /// Unknown codes have no default routing destination.
    pub fn select(&self, provider_code: &str) -> Option<&'a P> {
        self.profiles
            .iter()
            .find(|(code, _)| *code == provider_code)
            .map(|(_, p)| p)
    }
}
