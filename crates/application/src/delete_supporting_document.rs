use domain::supporting_document::{DeletedSupportingDocument, LiveSupportingDocument};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportingDocumentReferencedError;

/// Soft-deletes `document`, refusing while a live transaction references it.
pub fn delete_supporting_document(
    document: LiveSupportingDocument,
    referenced: bool,
) -> Result<DeletedSupportingDocument, SupportingDocumentReferencedError> {
    if referenced {
        return Err(SupportingDocumentReferencedError);
    }
    Ok(document.delete())
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use domain::ids::{SupportingDocumentId, UserId};
    use domain::supporting_document::ContentType;

    use super::*;

    fn document() -> LiveSupportingDocument {
        LiveSupportingDocument::new(
            SupportingDocumentId::new("d-1").unwrap(),
            "receipt.pdf".to_owned(),
            ContentType::Pdf,
            1,
            UserId::new("alice").unwrap(),
            DateTime::from_timestamp(1, 0).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn refuses_to_delete_a_referenced_supporting_document() {
        assert_eq!(
            delete_supporting_document(document(), true),
            Err(SupportingDocumentReferencedError)
        );
    }

    #[test]
    fn deletes_an_unreferenced_supporting_document() {
        let deleted = delete_supporting_document(document(), false).unwrap();
        assert_eq!(deleted.id(), document().id());
    }
}
