pub struct Pdp;
impl Pdp {
    pub fn can(_actor: &str) -> bool {
        true
    }
}

pub fn bypass_handler() -> bool {
    Pdp::can("usr_01J")
}
