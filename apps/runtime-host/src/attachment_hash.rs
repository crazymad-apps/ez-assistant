//! Attachment Blob 身份摘要的唯一编码规则。

pub(crate) use assistant_runtime::attachment_blob_hasher as new_hasher;
#[cfg(test)]
use sha2::Digest;

#[cfg(test)]
pub(crate) fn digest_bytes(original_name: &str, bytes: &[u8]) -> String {
    let mut hasher = new_hasher(original_name);
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::digest_bytes;

    #[test]
    fn blob_identity_depends_on_name_and_bytes() {
        assert_eq!(
            digest_bytes("a.txt", b"same"),
            digest_bytes("a.txt", b"same")
        );
        assert_ne!(
            digest_bytes("a.txt", b"same"),
            digest_bytes("b.txt", b"same")
        );
        assert_ne!(
            digest_bytes("a.txt", b"same"),
            digest_bytes("a.txt", b"different")
        );
    }
}
