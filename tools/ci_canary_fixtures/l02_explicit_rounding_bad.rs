pub enum RoundingMode {
    HalfUp,
}

impl Default for RoundingMode {
    fn default() -> Self {
        Self::HalfUp
    }
}
