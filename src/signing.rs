//! Network-independent Rust signer; bootstrap/transport remain under our control.
pub struct Signer(xitter_txid::transaction::ClientTransaction);
impl Signer {
    pub fn parse(html: &str, script: &str) -> Result<Self, String> {
        xitter_txid::transaction::ClientTransaction::new(html, script).map(Self).map_err(|_| "X signing data changed or is incomplete. Reconnect; no stale transaction ID was sent.".into())
    }
    pub fn sign(&self, method: &str, path: &str) -> Result<String, String> {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "System clock is invalid.")?
            .as_secs();
        if !(1_682_924_400..=1_682_924_400 + u64::from(u32::MAX)).contains(&seconds) {
            return Err("System clock is invalid.".into());
        }
        Ok(self.0.generate_transaction_id(method, path))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_bootstrap_is_rejected() {
        assert!(Signer::parse("", "").is_err());
    }
    #[test]
    fn signs_synthetic_bootstrap_and_binds_method_path() {
        let html = r#"<meta name="twitter-site-verification" content="AAAAAAAA"><svg id="loading-x-anim-0"><path d="M 10,30 C 0,0 0,0 0,0 h 0 s 0,0 0,0"></path></svg>"#;
        let signer = Signer::parse(html, "foo(e[0],16)bar(e[1],16)padding").unwrap();
        let get = signer
            .sign("GET", "/i/api/graphql/test/HomeTimeline")
            .unwrap();
        assert!(!get.is_empty());
        assert!(
            get.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
        );
        assert_ne!(
            get,
            signer
                .sign("POST", "/i/api/graphql/test/HomeTimeline")
                .unwrap()
        );
        assert_ne!(
            get,
            signer.sign("GET", "/i/api/graphql/test/Bookmarks").unwrap()
        );
    }
}
