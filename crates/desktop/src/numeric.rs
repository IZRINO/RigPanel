/// Parse an editor value into integer units, without rounding unseen digits.
pub(crate) fn decimal_units(text: &str, places: u32) -> Option<i32> {
    let text = text.trim();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) if places > 0 && fraction.len() <= places as usize => {
            (whole, fraction)
        }
        Some(_) => return None,
        None => (digits, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.parse::<i32>().ok()?;
    let decimals = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i32>().ok()?
    };
    let units = whole
        .checked_mul(10_i32.checked_pow(places)?)?
        .checked_add(decimals.checked_mul(10_i32.checked_pow(places - fraction.len() as u32)?)?)?;
    units.checked_mul(sign)
}

#[cfg(test)]
mod tests {
    use super::decimal_units;

    #[test]
    fn precise_eq_input_preserves_signed_hundredths_and_rejects_hidden_precision() {
        assert_eq!(decimal_units("-3.21", 2), Some(-321));
        assert_eq!(decimal_units("0.2", 2), Some(20));
        assert_eq!(decimal_units(" +1.2 ", 2), Some(120));
        assert_eq!(decimal_units("-0.01", 2), Some(-1));
        assert_eq!(decimal_units("12.000", 2), None);
        assert_eq!(decimal_units("81.5", 0), None);
        assert_eq!(decimal_units("NaN", 2), None);
        assert_eq!(decimal_units("1e2", 2), None);
        assert_eq!(decimal_units("-", 2), None);
    }
}
