//! Digit-level validation for domestic RU payment requisites (BIC-515, INN, UIN).

#![forbid(unsafe_code)]

/// Check whether `s` consists of exactly `width` ASCII digits.
#[must_use]
pub fn digits(s: &str, width: usize) -> bool {
    s.len() == width && s.bytes().all(|b| b.is_ascii_digit())
}

fn weighted_sum(bytes: &[u8], weights: &[u32]) -> u32 {
    bytes
        .iter()
        .zip(weights.iter().cycle())
        .map(|(b, w)| u32::from(b - b'0') * w)
        .sum()
}

fn account_key(bic: &str, account: &str, correspondent: bool) -> bool {
    if !digits(bic, 9)
        || !digits(account, 20)
        || bic.bytes().all(|b| b == b'0')
        || account.bytes().all(|b| b == b'0')
    {
        return false;
    }
    let code = bic.as_bytes();
    let prefix = if correspondent {
        [b'0', code[4], code[5]]
    } else {
        [code[6], code[7], code[8]]
    };
    let weights = [7, 1, 3];
    let sum = weighted_sum(&prefix, &weights) + weighted_sum(account.as_bytes(), &weights);
    sum.is_multiple_of(10)
}

/// Verify a customer account using the last three BIC digits and the 7/1/3 key.
#[must_use]
pub fn valid_customer_account(bic: &str, account: &str) -> bool {
    account_key(bic, account, false)
}

/// Verify the account of the bank itself using zero and BIC digits five and six.
#[must_use]
pub fn valid_correspondent_account(bic: &str, account: &str) -> bool {
    account_key(bic, account, true)
}

/// Verify the control digits of either a legal entity (10-digit) or individual (12-digit) INN.
#[must_use]
pub fn valid_inn(inn: &str) -> bool {
    if !inn.bytes().all(|b| b.is_ascii_digit()) || inn.bytes().all(|b| b == b'0') {
        return false;
    }
    let bytes = inn.as_bytes();
    let check = |weights: &[u32]| {
        weighted_sum(&bytes[..weights.len()], weights) % 11 % 10
            == u32::from(bytes[weights.len()] - b'0')
    };
    match bytes.len() {
        10 => check(&[2, 4, 10, 3, 5, 9, 4, 6, 8]),
        12 => check(&[7, 2, 4, 10, 3, 5, 9, 4, 6, 8]) && check(&[3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8]),
        _ => false,
    }
}

/// Validate the no-identifier sentinel (`"0"`) or the mod-11 control digit of a 20/25-digit UIN.
#[must_use]
pub fn valid_uin(uin: &str) -> bool {
    if uin == "0" {
        return true;
    }
    if !(digits(uin, 20) || digits(uin, 25)) || uin.bytes().all(|b| b == b'0') {
        return false;
    }
    let bytes = uin.as_bytes();
    let body = &bytes[..bytes.len() - 1];
    let mut key = weighted_sum(body, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]) % 11;
    if key == 10 {
        key = weighted_sum(body, &[3, 4, 5, 6, 7, 8, 9, 10, 1, 2]) % 11 % 10;
    }
    key == u32::from(bytes[bytes.len() - 1] - b'0')
}
