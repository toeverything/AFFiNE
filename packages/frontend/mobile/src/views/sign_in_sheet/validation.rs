//! Client-side email format validation tests for `SignInSheet`, delegating to the single
//! authoritative validator on [`crate::state::CloudShellState::is_valid_email`].

#[cfg(test)]
mod tests {
    use crate::state::CloudShellState;

    #[test]
    fn validates_email_addresses_table_driven() {
        let long_label = format!("lin@{}.com", "a".repeat(64));
        let max_label = format!("lin@{}.com", "a".repeat(63));
        let cases: [(&str, bool); 21] = [
            ("lin@example.com", true),
            ("  lin.park+tag@sub.example.org  ", true),
            ("user@[192.168.1.1]", true),
            (&max_label, true),
            ("", false),
            ("   ", false),
            ("not-an-email", false),
            ("@example.com", false),
            ("lin@", false),
            ("lin@localhost", false),
            ("lin@example.c", false),
            ("lin..park@example.com", false),
            (".lin@example.com", false),
            ("lin.@example.com", false),
            ("lin@exam ple.com", false),
            ("lin@-example.com", false),
            ("lin@example-.com", false),
            ("lin@a@b.com", false),
            ("\"lin\npark\"@example.com", false),
            ("\"lin\r\tpark\"@example.com", false),
            (&long_label, false),
        ];
        for (input, expected) in cases {
            assert_eq!(
                CloudShellState::is_valid_email(input),
                expected,
                "input: {input:?}"
            );
        }
    }
}
