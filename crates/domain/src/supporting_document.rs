//! Supporting documents: one file each, such as a receipt or an invoice,
//! evidencing any number of transactions.

use crate::ids::{SupportingDocumentId, UserId};

/// The largest supporting document file accepted, in bytes.
pub const MAX_FILE_SIZE: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentType {
    Pdf,
    Jpeg,
    Png,
    Webp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedContentTypeError {
    pub media_type: String,
}

impl ContentType {
    pub fn from_media_type(media_type: &str) -> Result<Self, UnsupportedContentTypeError> {
        match media_type {
            "application/pdf" => Ok(Self::Pdf),
            "image/jpeg" => Ok(Self::Jpeg),
            "image/png" => Ok(Self::Png),
            "image/webp" => Ok(Self::Webp),
            _ => Err(UnsupportedContentTypeError {
                media_type: media_type.to_owned(),
            }),
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportingDocumentError {
    /// The file name is empty or only whitespace.
    FileNameBlank,
    FileEmpty,
    FileTooLarge {
        size: u64,
    },
}

/// The record of one stored file. It names no transaction: which supporting
/// documents a transaction references is part of the transaction's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSupportingDocument {
    id: SupportingDocumentId,
    file_name: String,
    content_type: ContentType,
    size: u64,
    uploaded_by: UserId,
}

/// A soft-deleted supporting document. Its file stays stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedSupportingDocument {
    id: SupportingDocumentId,
    file_name: String,
    content_type: ContentType,
    size: u64,
    uploaded_by: UserId,
}

impl LiveSupportingDocument {
    /// Refuses a blank file name, an empty file, and one larger than
    /// [`MAX_FILE_SIZE`].
    pub fn new(
        id: SupportingDocumentId,
        file_name: String,
        content_type: ContentType,
        size: u64,
        uploaded_by: UserId,
    ) -> Result<Self, SupportingDocumentError> {
        if file_name.trim().is_empty() {
            return Err(SupportingDocumentError::FileNameBlank);
        }
        if size == 0 {
            return Err(SupportingDocumentError::FileEmpty);
        }
        if size > MAX_FILE_SIZE {
            return Err(SupportingDocumentError::FileTooLarge { size });
        }
        Ok(Self {
            id,
            file_name,
            content_type,
            size,
            uploaded_by,
        })
    }

    pub fn id(&self) -> &SupportingDocumentId {
        &self.id
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    pub fn content_type(&self) -> ContentType {
        self.content_type
    }

    /// The file size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn uploaded_by(&self) -> &UserId {
        &self.uploaded_by
    }

    /// Soft-deletes the record. Whether a live transaction still references it
    /// is for the caller to check first.
    pub fn delete(self) -> DeletedSupportingDocument {
        DeletedSupportingDocument {
            id: self.id,
            file_name: self.file_name,
            content_type: self.content_type,
            size: self.size,
            uploaded_by: self.uploaded_by,
        }
    }
}

impl DeletedSupportingDocument {
    pub fn id(&self) -> &SupportingDocumentId {
        &self.id
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    pub fn content_type(&self) -> ContentType {
        self.content_type
    }

    /// The file size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn uploaded_by(&self) -> &UserId {
        &self.uploaded_by
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::user;

    fn document(
        file_name: &str,
        size: u64,
    ) -> Result<LiveSupportingDocument, SupportingDocumentError> {
        LiveSupportingDocument::new(
            SupportingDocumentId::new("d-1").unwrap(),
            file_name.to_owned(),
            ContentType::Pdf,
            size,
            user("alice"),
        )
    }

    #[test]
    fn accepts_pdf_jpeg_png_and_webp_only() {
        for media_type in ["application/pdf", "image/jpeg", "image/png", "image/webp"] {
            let content_type = ContentType::from_media_type(media_type).unwrap();
            assert_eq!(content_type.media_type(), media_type);
        }
        assert_eq!(
            ContentType::from_media_type("image/gif"),
            Err(UnsupportedContentTypeError {
                media_type: "image/gif".to_owned()
            })
        );
    }

    #[test]
    fn refuses_a_blank_name_an_empty_file_and_one_too_large() {
        assert_eq!(
            document(" ", 1),
            Err(SupportingDocumentError::FileNameBlank)
        );
        assert_eq!(
            document("receipt.pdf", 0),
            Err(SupportingDocumentError::FileEmpty)
        );
        assert_eq!(
            document("receipt.pdf", MAX_FILE_SIZE + 1),
            Err(SupportingDocumentError::FileTooLarge {
                size: MAX_FILE_SIZE + 1
            })
        );
        assert!(document("receipt.pdf", MAX_FILE_SIZE).is_ok());
    }

    #[test]
    fn keeps_the_file_record_when_deleted() {
        let live = document("receipt.pdf", 1).unwrap();
        let deleted = live.clone().delete();
        assert_eq!(deleted.id(), live.id());
        assert_eq!(deleted.file_name(), "receipt.pdf");
        assert_eq!(deleted.content_type(), ContentType::Pdf);
        assert_eq!(deleted.size(), 1);
        assert_eq!(deleted.uploaded_by(), &user("alice"));
    }
}
