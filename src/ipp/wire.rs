//! RFC 8010 / 8011 binary IPP 1.1 and 2.0 wire-protocol encoder and decoder.

use crate::error::PrintError;

/// IPP 1.1 protocol version `(major, minor)`.
pub const IPP_V1_1: (u8, u8) = (1, 1);

/// IPP 2.0 protocol version `(major, minor)`.
pub const IPP_V2_0: (u8, u8) = (2, 0);

/// IPP operation: `Print-Job` (RFC 8011 §4.2.1).
pub const OP_PRINT_JOB: u16 = 0x0002;
/// IPP operation: `Validate-Job` (RFC 8011 §4.2.3).
pub const OP_VALIDATE_JOB: u16 = 0x0004;
/// IPP operation: `Cancel-Job` (RFC 8011 §4.3.3).
pub const OP_CANCEL_JOB: u16 = 0x0008;
/// IPP operation: `Get-Job-Attributes` (RFC 8011 §4.3.4).
pub const OP_GET_JOB_ATTRIBUTES: u16 = 0x0009;
/// IPP operation: `Get-Jobs` (RFC 8011 §4.2.6).
pub const OP_GET_JOBS: u16 = 0x000A;
/// IPP operation: `Get-Printer-Attributes` (RFC 8011 §4.2.5).
pub const OP_GET_PRINTER_ATTRIBUTES: u16 = 0x000B;
/// CUPS extension operation: `CUPS-Get-Default`.
pub const OP_CUPS_GET_DEFAULT: u16 = 0x4001;
/// CUPS extension operation: `CUPS-Get-Printers`.
pub const OP_CUPS_GET_PRINTERS: u16 = 0x4002;

/// IPP delimiter tag: `operation-attributes-tag`.
pub const TAG_OPERATION_ATTRIBUTES: u8 = 0x01;
/// IPP delimiter tag: `job-attributes-tag`.
pub const TAG_JOB_ATTRIBUTES: u8 = 0x02;
/// IPP delimiter tag: `end-of-attributes-tag`.
pub const TAG_END_OF_ATTRIBUTES: u8 = 0x03;
/// IPP delimiter tag: `printer-attributes-tag`.
pub const TAG_PRINTER_ATTRIBUTES: u8 = 0x04;
/// IPP delimiter tag: `unsupported-attributes-tag`.
pub const TAG_UNSUPPORTED_ATTRIBUTES: u8 = 0x05;

/// IPP value tag: `integer`.
pub const TAG_INTEGER: u8 = 0x21;
/// IPP value tag: `boolean`.
pub const TAG_BOOLEAN: u8 = 0x22;
/// IPP value tag: `enum`.
pub const TAG_ENUM: u8 = 0x23;
/// IPP value tag: `octetString`.
pub const TAG_OCTET_STRING: u8 = 0x30;
/// IPP value tag: `resolution`.
pub const TAG_RESOLUTION: u8 = 0x32;
/// IPP value tag: `rangeOfInteger`.
pub const TAG_RANGE_OF_INTEGER: u8 = 0x33;
/// IPP value tag: `textWithoutLanguage`.
pub const TAG_TEXT_WITHOUT_LANGUAGE: u8 = 0x41;
/// IPP value tag: `nameWithoutLanguage`.
pub const TAG_NAME_WITHOUT_LANGUAGE: u8 = 0x42;
/// IPP value tag: `keyword`.
pub const TAG_KEYWORD: u8 = 0x44;
/// IPP value tag: `uri`.
pub const TAG_URI: u8 = 0x45;
/// IPP value tag: `uriScheme`.
pub const TAG_URI_SCHEME: u8 = 0x46;
/// IPP value tag: `charset`.
pub const TAG_CHARSET: u8 = 0x47;
/// IPP value tag: `naturalLanguage`.
pub const TAG_NATURAL_LANGUAGE: u8 = 0x48;
/// IPP value tag: `mimeMediaType`.
pub const TAG_MIME_MEDIA_TYPE: u8 = 0x49;
/// IPP value tag: `extension` (RFC 8010 §3.5.2, followed by 4-byte extended tag).
pub const TAG_EXTENSION: u8 = 0x7F;

const MAX_IPP_FIELD_LEN: usize = i16::MAX as usize;
const MAX_IPP_DECODE_GROUPS: usize = 4_096;
const MAX_IPP_DECODE_ATTRIBUTES: usize = 65_536;
const MAX_IPP_DECODE_VALUES: usize = 262_144;

/// IPP status code: `successful-ok`.
pub const STATUS_SUCCESSFUL_OK: u16 = 0x0000;
/// IPP status code: `successful-ok-ignored-or-substituted-attributes`.
pub const STATUS_SUCCESSFUL_OK_IGNORED_OR_SUBSTITUTED: u16 = 0x0001;
/// IPP status code: `client-error-bad-request`.
pub const STATUS_CLIENT_ERROR_BAD_REQUEST: u16 = 0x0400;
/// IPP status code: `client-error-not-found`.
pub const STATUS_CLIENT_ERROR_NOT_FOUND: u16 = 0x0406;

/// Resolution unit: dots per inch (RFC 8010 §3.9).
pub const RESOLUTION_UNITS_DPI: u8 = 3;
/// Resolution unit: dots per centimeter (RFC 8010 §3.9).
pub const RESOLUTION_UNITS_DPCM: u8 = 4;

/// Typed RFC 8010 IPP attribute value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IppValue {
    /// Signed 32-bit integer (`0x21`).
    Integer(i32),
    /// Boolean (`0x22`).
    Boolean(bool),
    /// Enumeration integer (`0x23`).
    Enum(i32),
    /// Arbitrary octet string (`0x30`).
    OctetString(Vec<u8>),
    /// Cross-feed x feed resolution (`0x32`).
    Resolution {
        /// Cross-feed direction resolution.
        cross_feed: i32,
        /// Feed direction resolution.
        feed: i32,
        /// Units (`3` = dpi, `4` = dpcm).
        units: u8,
    },
    /// Inclusive integer range (`0x33`).
    RangeOfInteger {
        /// Lower bound.
        lower: i32,
        /// Upper bound.
        upper: i32,
    },
    /// Text string without explicit language (`0x41`).
    TextWithoutLanguage(String),
    /// Name string without explicit language (`0x42`).
    NameWithoutLanguage(String),
    /// Keyword token (`0x44`).
    Keyword(String),
    /// URI string (`0x45`).
    Uri(String),
    /// URI scheme token (`0x46`).
    UriScheme(String),
    /// Charset token (`0x47`, e.g. `"utf-8"`).
    Charset(String),
    /// Natural language tag (`0x48`, e.g. `"en"`).
    NaturalLanguage(String),
    /// MIME media type (`0x49`, e.g. `"application/octet-stream"`).
    MimeMediaType(String),
    /// Unrecognized or extension value tag preserved verbatim.
    Raw {
        /// Raw IPP value tag byte.
        tag: u8,
        /// Raw value payload bytes.
        bytes: Vec<u8>,
    },
}

impl IppValue {
    /// Returns the RFC 8010 value tag byte for this value.
    pub fn tag(&self) -> u8 {
        match self {
            Self::Integer(_) => TAG_INTEGER,
            Self::Boolean(_) => TAG_BOOLEAN,
            Self::Enum(_) => TAG_ENUM,
            Self::OctetString(_) => TAG_OCTET_STRING,
            Self::Resolution { .. } => TAG_RESOLUTION,
            Self::RangeOfInteger { .. } => TAG_RANGE_OF_INTEGER,
            Self::TextWithoutLanguage(_) => TAG_TEXT_WITHOUT_LANGUAGE,
            Self::NameWithoutLanguage(_) => TAG_NAME_WITHOUT_LANGUAGE,
            Self::Keyword(_) => TAG_KEYWORD,
            Self::Uri(_) => TAG_URI,
            Self::UriScheme(_) => TAG_URI_SCHEME,
            Self::Charset(_) => TAG_CHARSET,
            Self::NaturalLanguage(_) => TAG_NATURAL_LANGUAGE,
            Self::MimeMediaType(_) => TAG_MIME_MEDIA_TYPE,
            Self::Raw { tag, .. } => *tag,
        }
    }

    /// Returns this value as a string slice if it is a string-typed IPP value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::TextWithoutLanguage(s)
            | Self::NameWithoutLanguage(s)
            | Self::Keyword(s)
            | Self::Uri(s)
            | Self::UriScheme(s)
            | Self::Charset(s)
            | Self::NaturalLanguage(s)
            | Self::MimeMediaType(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns this value as an `i32` if it is an `Integer` or `Enum`.
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Integer(v) | Self::Enum(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns this value as a `bool` if it is a `Boolean`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(v) => Some(*v),
            _ => None,
        }
    }

    /// Formats a `Resolution` value as `"<x>x<y>dpi"` or `"<x>x<y>dpcm"`.
    pub fn format_resolution(&self) -> Option<String> {
        match self {
            Self::Resolution {
                cross_feed,
                feed,
                units,
            } => {
                let suffix = match *units {
                    RESOLUTION_UNITS_DPI => "dpi",
                    RESOLUTION_UNITS_DPCM => "dpcm",
                    _ => "u",
                };
                Some(format!("{cross_feed}x{feed}{suffix}"))
            },
            _ => None,
        }
    }

    fn encode_bytes(&self, out: &mut Vec<u8>) {
        match self {
            Self::Integer(v) | Self::Enum(v) => out.extend_from_slice(&v.to_be_bytes()),
            Self::Boolean(v) => out.push(u8::from(*v)),
            Self::OctetString(b) | Self::Raw { bytes: b, .. } => out.extend_from_slice(b),
            Self::Resolution {
                cross_feed,
                feed,
                units,
            } => {
                out.extend_from_slice(&cross_feed.to_be_bytes());
                out.extend_from_slice(&feed.to_be_bytes());
                out.push(*units);
            },
            Self::RangeOfInteger { lower, upper } => {
                out.extend_from_slice(&lower.to_be_bytes());
                out.extend_from_slice(&upper.to_be_bytes());
            },
            Self::TextWithoutLanguage(s)
            | Self::NameWithoutLanguage(s)
            | Self::Keyword(s)
            | Self::Uri(s)
            | Self::UriScheme(s)
            | Self::Charset(s)
            | Self::NaturalLanguage(s)
            | Self::MimeMediaType(s) => out.extend_from_slice(s.as_bytes()),
        }
    }

    fn decode(tag: u8, bytes: &[u8]) -> Result<Self, PrintError> {
        match tag {
            TAG_INTEGER => {
                let arr: [u8; 4] = bytes.try_into().map_err(|_| {
                    PrintError::Protocol(format!("IPP integer expected 4 bytes, got {}", bytes.len()))
                })?;
                Ok(Self::Integer(i32::from_be_bytes(arr)))
            },
            TAG_BOOLEAN => {
                if bytes.len() != 1 {
                    return Err(PrintError::Protocol(format!(
                        "IPP boolean expected 1 byte, got {}",
                        bytes.len()
                    )));
                }
                Ok(Self::Boolean(bytes[0] != 0))
            },
            TAG_ENUM => {
                let arr: [u8; 4] = bytes.try_into().map_err(|_| {
                    PrintError::Protocol(format!("IPP enum expected 4 bytes, got {}", bytes.len()))
                })?;
                Ok(Self::Enum(i32::from_be_bytes(arr)))
            },
            TAG_OCTET_STRING => Ok(Self::OctetString(bytes.to_vec())),
            TAG_RESOLUTION => {
                if bytes.len() != 9 {
                    return Err(PrintError::Protocol(format!(
                        "IPP resolution expected 9 bytes, got {}",
                        bytes.len()
                    )));
                }
                let cross_feed = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let feed = i32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                let units = bytes[8];
                Ok(Self::Resolution {
                    cross_feed,
                    feed,
                    units,
                })
            },
            TAG_RANGE_OF_INTEGER => {
                if bytes.len() != 8 {
                    return Err(PrintError::Protocol(format!(
                        "IPP rangeOfInteger expected 8 bytes, got {}",
                        bytes.len()
                    )));
                }
                let lower = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let upper = i32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                Ok(Self::RangeOfInteger { lower, upper })
            },
            TAG_TEXT_WITHOUT_LANGUAGE => {
                Ok(Self::TextWithoutLanguage(String::from_utf8_lossy(bytes).into_owned()))
            },
            TAG_NAME_WITHOUT_LANGUAGE => {
                Ok(Self::NameWithoutLanguage(String::from_utf8_lossy(bytes).into_owned()))
            },
            TAG_KEYWORD => Ok(Self::Keyword(String::from_utf8_lossy(bytes).into_owned())),
            TAG_URI => Ok(Self::Uri(String::from_utf8_lossy(bytes).into_owned())),
            TAG_URI_SCHEME => Ok(Self::UriScheme(String::from_utf8_lossy(bytes).into_owned())),
            TAG_CHARSET => Ok(Self::Charset(String::from_utf8_lossy(bytes).into_owned())),
            TAG_NATURAL_LANGUAGE => Ok(Self::NaturalLanguage(String::from_utf8_lossy(bytes).into_owned())),
            TAG_MIME_MEDIA_TYPE => Ok(Self::MimeMediaType(String::from_utf8_lossy(bytes).into_owned())),
            other => Ok(Self::Raw {
                tag: other,
                bytes: bytes.to_vec(),
            }),
        }
    }
}

/// Named IPP attribute carrying one or more values (RFC 8010 §3.1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppAttribute {
    /// Attribute name (e.g. `"printer-uri"`, `"document-format-supported"`).
    pub name: String,
    /// Ordered values belonging to this attribute.
    pub values: Vec<IppValue>,
}

impl IppAttribute {
    /// Creates a single-valued attribute.
    pub fn single(name: impl Into<String>, value: IppValue) -> Self {
        Self {
            name: name.into(),
            values: vec![value],
        }
    }

    /// Creates a multi-valued attribute.
    pub fn multi(name: impl Into<String>, values: Vec<IppValue>) -> Self {
        Self {
            name: name.into(),
            values,
        }
    }

    /// Returns the first value, if any.
    pub fn first(&self) -> Option<&IppValue> {
        self.values.first()
    }
}

/// Contiguous group of attributes introduced by a delimiter tag (e.g. `0x01`, `0x02`, `0x04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppAttributeGroup {
    /// Group delimiter tag.
    pub tag: u8,
    /// Ordered attributes in this group.
    pub attributes: Vec<IppAttribute>,
}

impl IppAttributeGroup {
    /// Creates an empty attribute group with the specified delimiter tag.
    pub fn new(tag: u8) -> Self {
        Self {
            tag,
            attributes: Vec::new(),
        }
    }

    /// Appends a single-valued attribute to the group.
    pub fn push(&mut self, name: impl Into<String>, value: IppValue) -> &mut Self {
        self.attributes.push(IppAttribute::single(name, value));
        self
    }

    /// Appends a multi-valued attribute to the group.
    pub fn push_multi(&mut self, name: impl Into<String>, values: Vec<IppValue>) -> &mut Self {
        self.attributes.push(IppAttribute::multi(name, values));
        self
    }

    /// Finds the first attribute matching `name`.
    pub fn get(&self, name: &str) -> Option<&IppAttribute> {
        self.attributes.iter().find(|attr| attr.name == name)
    }

    /// Returns the first string value of attribute `name`, if present.
    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.get(name)?.first()?.as_str()
    }

    /// Returns all string values of attribute `name`.
    pub fn get_strings(&self, name: &str) -> Vec<String> {
        self.get(name)
            .map(|attr| {
                attr.values
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns the first integer or enum value of attribute `name`, if present.
    pub fn get_i32(&self, name: &str) -> Option<i32> {
        self.get(name)?.first()?.as_i32()
    }

    /// Returns the first boolean value of attribute `name`, if present.
    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.get(name)?.first()?.as_bool()
    }
}

/// Binary IPP request message (RFC 8010 §3.1.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppRequest {
    /// Protocol version `(major, minor)`.
    pub version: (u8, u8),
    /// 16-bit IPP operation ID.
    pub operation_id: u16,
    /// Client-assigned request correlation ID.
    pub request_id: u32,
    /// Attribute groups preceding `end-of-attributes-tag`.
    pub groups: Vec<IppAttributeGroup>,
    /// Optional document payload bytes following `end-of-attributes-tag`.
    pub payload: Vec<u8>,
}

impl IppRequest {
    /// Creates an IPP request pre-populated with required `attributes-charset` and
    /// `attributes-natural-language` operation attributes.
    pub fn new(version: (u8, u8), operation_id: u16, request_id: u32) -> Self {
        let mut op_group = IppAttributeGroup::new(TAG_OPERATION_ATTRIBUTES);
        op_group.push("attributes-charset", IppValue::Charset("utf-8".to_owned()));
        op_group.push("attributes-natural-language", IppValue::NaturalLanguage("en".to_owned()));
        Self {
            version,
            operation_id,
            request_id,
            groups: vec![op_group],
            payload: Vec::new(),
        }
    }

    /// Returns a mutable reference to the first `operation-attributes` group.
    pub fn operation_attributes_mut(&mut self) -> &mut IppAttributeGroup {
        if let Some(pos) = self.groups.iter().position(|g| g.tag == TAG_OPERATION_ATTRIBUTES) {
            &mut self.groups[pos]
        } else {
            self.groups
                .insert(0, IppAttributeGroup::new(TAG_OPERATION_ATTRIBUTES));
            &mut self.groups[0]
        }
    }

    /// Returns a reference to the first `operation-attributes` group, if present.
    pub fn operation_attributes(&self) -> Option<&IppAttributeGroup> {
        self.groups.iter().find(|g| g.tag == TAG_OPERATION_ATTRIBUTES)
    }

    /// Encodes this IPP request into RFC 8010 binary wire format.
    pub fn encode(&self) -> Result<Vec<u8>, PrintError> {
        encode_request(self)
    }
}

/// Binary IPP response message (RFC 8010 §3.1.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppResponse {
    /// Protocol version `(major, minor)`.
    pub version: (u8, u8),
    /// 16-bit IPP status code.
    pub status_code: u16,
    /// Echoed request correlation ID.
    pub request_id: u32,
    /// Attribute groups preceding `end-of-attributes-tag`.
    pub groups: Vec<IppAttributeGroup>,
    /// Optional trailing response payload bytes.
    pub payload: Vec<u8>,
}

impl IppResponse {
    /// Creates an IPP response with standard `attributes-charset` and `attributes-natural-language`.
    pub fn new(version: (u8, u8), status_code: u16, request_id: u32) -> Self {
        let mut op_group = IppAttributeGroup::new(TAG_OPERATION_ATTRIBUTES);
        op_group.push("attributes-charset", IppValue::Charset("utf-8".to_owned()));
        op_group.push("attributes-natural-language", IppValue::NaturalLanguage("en".to_owned()));
        Self {
            version,
            status_code,
            request_id,
            groups: vec![op_group],
            payload: Vec::new(),
        }
    }

    /// Returns whether `status_code` is in the RFC 8011 success range (`0x0000..=0x00FF`).
    pub fn is_success(&self) -> bool {
        is_success_status(self.status_code)
    }

    /// Returns the `status-message` operation attribute, if present.
    pub fn status_message(&self) -> Option<&str> {
        self.groups
            .iter()
            .find(|g| g.tag == TAG_OPERATION_ATTRIBUTES)
            .and_then(|g| g.get_str("status-message"))
    }

    /// Returns an iterator over attribute groups matching `tag`.
    pub fn groups_by_tag(&self, tag: u8) -> impl Iterator<Item = &IppAttributeGroup> {
        self.groups.iter().filter(move |g| g.tag == tag)
    }

    /// Encodes this IPP response into RFC 8010 binary wire format.
    pub fn encode(&self) -> Result<Vec<u8>, PrintError> {
        encode_response(self)
    }
}

/// Returns `true` if `status_code` indicates a successful IPP status (`0x0000..=0x00FF`).
pub fn is_success_status(status_code: u16) -> bool {
    status_code <= 0x00FF
}

/// Maps standard RFC 8011 IPP status codes to their IANA keyword names.
pub fn status_code_name(status_code: u16) -> &'static str {
    match status_code {
        0x0000 => "successful-ok",
        0x0001 => "successful-ok-ignored-or-substituted-attributes",
        0x0002 => "successful-ok-conflicting-attributes",
        0x0400 => "client-error-bad-request",
        0x0401 => "client-error-forbidden",
        0x0402 => "client-error-not-authenticated",
        0x0403 => "client-error-not-authorized",
        0x0404 => "client-error-not-possible",
        0x0405 => "client-error-timeout",
        0x0406 => "client-error-not-found",
        0x0407 => "client-error-gone",
        0x0408 => "client-error-request-entity-too-large",
        0x0409 => "client-error-request-value-too-long",
        0x040A => "client-error-document-format-not-supported",
        0x040B => "client-error-attributes-or-values-not-supported",
        0x040C => "client-error-uri-scheme-not-supported",
        0x040D => "client-error-charset-not-supported",
        0x040E => "client-error-conflicting-attributes",
        0x0500 => "server-error-internal-error",
        0x0501 => "server-error-operation-not-supported",
        0x0502 => "server-error-service-unavailable",
        0x0503 => "server-error-version-not-supported",
        0x0504 => "server-error-device-error",
        0x0505 => "server-error-temporary-error",
        0x0506 => "server-error-not-accepting-jobs",
        0x0507 => "server-error-busy",
        0x0508 => "server-error-job-canceled",
        _ => "unknown-status",
    }
}

/// Encodes an [`IppRequest`] into RFC 8010 binary bytes.
pub fn encode_request(req: &IppRequest) -> Result<Vec<u8>, PrintError> {
    encode_message(req.version, req.operation_id, req.request_id, &req.groups, &req.payload)
}

/// Encodes an [`IppResponse`] into RFC 8010 binary bytes.
pub fn encode_response(resp: &IppResponse) -> Result<Vec<u8>, PrintError> {
    encode_message(resp.version, resp.status_code, resp.request_id, &resp.groups, &resp.payload)
}

/// Decodes an RFC 8010 binary IPP request.
pub fn decode_request(bytes: &[u8]) -> Result<IppRequest, PrintError> {
    let (version, operation_id, request_id, groups, payload) = decode_message(bytes)?;
    Ok(IppRequest {
        version,
        operation_id,
        request_id,
        groups,
        payload,
    })
}

/// Decodes an RFC 8010 binary IPP response.
pub fn decode_response(bytes: &[u8]) -> Result<IppResponse, PrintError> {
    let (version, status_code, request_id, groups, payload) = decode_message(bytes)?;
    Ok(IppResponse {
        version,
        status_code,
        request_id,
        groups,
        payload,
    })
}

fn encode_message(
    version: (u8, u8),
    op_or_status: u16,
    request_id: u32,
    groups: &[IppAttributeGroup],
    payload: &[u8],
) -> Result<Vec<u8>, PrintError> {
    let mut out = Vec::with_capacity(128 + payload.len());
    out.push(version.0);
    out.push(version.1);
    out.extend_from_slice(&op_or_status.to_be_bytes());
    out.extend_from_slice(&request_id.to_be_bytes());

    let mut val_buf = Vec::new();
    for group in groups {
        if group.tag == 0x00 || group.tag == TAG_END_OF_ATTRIBUTES || group.tag > 0x0F {
            return Err(PrintError::Protocol(format!(
                "invalid IPP group delimiter tag 0x{:02x}",
                group.tag
            )));
        }
        out.push(group.tag);
        for attr in &group.attributes {
            if attr.values.is_empty() {
                continue;
            }
            if attr.name.is_empty() {
                return Err(PrintError::Protocol("IPP attribute name must not be empty".to_owned()));
            }
            let name_bytes = attr.name.as_bytes();
            if name_bytes.len() > MAX_IPP_FIELD_LEN {
                return Err(PrintError::Protocol(format!(
                    "IPP attribute name '{}' exceeds {MAX_IPP_FIELD_LEN} bytes",
                    attr.name
                )));
            }
            let name_len = name_bytes.len() as u16;
            for (idx, value) in attr.values.iter().enumerate() {
                let tag = value.tag();
                if tag <= 0x0F {
                    return Err(PrintError::Protocol(format!(
                        "invalid IPP value tag 0x{tag:02x} for attribute '{}'",
                        attr.name
                    )));
                }
                val_buf.clear();
                value.encode_bytes(&mut val_buf);
                out.push(tag);
                let payload_slice: &[u8] = if tag == TAG_EXTENSION {
                    if val_buf.len() < 4 {
                        return Err(PrintError::Protocol(format!(
                            "IPP extension value (0x7f) for '{}' requires at least 4 tag bytes",
                            attr.name
                        )));
                    }
                    out.extend_from_slice(&val_buf[..4]);
                    &val_buf[4..]
                } else {
                    &val_buf
                };
                if idx == 0 {
                    out.extend_from_slice(&name_len.to_be_bytes());
                    out.extend_from_slice(name_bytes);
                } else {
                    // RFC 8010 §3.1.4: additional values of a multi-valued attribute carry name-length 0.
                    out.extend_from_slice(&0u16.to_be_bytes());
                }
                if payload_slice.len() > MAX_IPP_FIELD_LEN {
                    return Err(PrintError::Protocol(format!(
                        "IPP attribute '{}' value length ({}) exceeds {MAX_IPP_FIELD_LEN} bytes",
                        attr.name,
                        payload_slice.len()
                    )));
                }
                let val_len = payload_slice.len() as u16;
                out.extend_from_slice(&val_len.to_be_bytes());
                out.extend_from_slice(payload_slice);
            }
        }
    }

    out.push(TAG_END_OF_ATTRIBUTES);
    out.extend_from_slice(payload);
    Ok(out)
}

#[allow(clippy::type_complexity)]
fn decode_message(bytes: &[u8]) -> Result<((u8, u8), u16, u32, Vec<IppAttributeGroup>, Vec<u8>), PrintError> {
    if bytes.len() < 9 {
        return Err(PrintError::Protocol(format!(
            "IPP message too short ({} bytes, minimum 9)",
            bytes.len()
        )));
    }
    let version = (bytes[0], bytes[1]);
    let op_or_status = u16::from_be_bytes([bytes[2], bytes[3]]);
    let request_id = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);

    let mut pos = 8usize;
    let mut groups: Vec<IppAttributeGroup> = Vec::new();
    let mut total_attributes = 0usize;
    let mut total_values = 0usize;
    let mut saw_end = false;

    while pos < bytes.len() {
        let tag = bytes[pos];
        pos += 1;

        if tag == TAG_END_OF_ATTRIBUTES {
            saw_end = true;
            break;
        }

        if tag == 0x00 {
            return Err(PrintError::Protocol("reserved IPP delimiter tag 0x00".to_owned()));
        }

        if tag <= 0x0F {
            if groups.len() >= MAX_IPP_DECODE_GROUPS {
                return Err(PrintError::Protocol(format!(
                    "IPP message exceeds maximum attribute group limit ({MAX_IPP_DECODE_GROUPS})"
                )));
            }
            groups.push(IppAttributeGroup::new(tag));
            continue;
        }

        let current_group = groups.last_mut().ok_or_else(|| {
            PrintError::Protocol(format!("IPP value tag 0x{tag:02x} appeared before any group delimiter tag"))
        })?;

        let ext_tag_bytes: Option<[u8; 4]> = if tag == TAG_EXTENSION {
            if bytes.len() - pos < 4 {
                return Err(PrintError::Protocol("truncated IPP 0x7f extension value tag".to_owned()));
            }
            let ext = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
            pos += 4;
            Some(ext)
        } else {
            None
        };

        if bytes.len() - pos < 2 {
            return Err(PrintError::Protocol("truncated IPP attribute name length".to_owned()));
        }
        let raw_name_len = i16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        if raw_name_len < 0 {
            return Err(PrintError::Protocol(format!(
                "invalid negative IPP attribute name length ({raw_name_len})"
            )));
        }
        let name_len = raw_name_len as usize;
        pos += 2;
        if bytes.len() - pos < name_len {
            return Err(PrintError::Protocol("truncated IPP attribute name".to_owned()));
        }
        let name = String::from_utf8_lossy(&bytes[pos..pos + name_len]).into_owned();
        pos += name_len;

        if bytes.len() - pos < 2 {
            return Err(PrintError::Protocol("truncated IPP attribute value length".to_owned()));
        }
        let raw_val_len = i16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        if raw_val_len < 0 {
            return Err(PrintError::Protocol(format!(
                "invalid negative IPP attribute value length ({raw_val_len})"
            )));
        }
        let val_len = raw_val_len as usize;
        pos += 2;
        if bytes.len() - pos < val_len {
            return Err(PrintError::Protocol("truncated IPP attribute value".to_owned()));
        }
        let value = if let Some(ext) = ext_tag_bytes {
            let mut combined = Vec::with_capacity(4 + val_len);
            combined.extend_from_slice(&ext);
            combined.extend_from_slice(&bytes[pos..pos + val_len]);
            IppValue::Raw {
                tag: TAG_EXTENSION,
                bytes: combined,
            }
        } else {
            IppValue::decode(tag, &bytes[pos..pos + val_len])?
        };
        pos += val_len;

        if total_values >= MAX_IPP_DECODE_VALUES {
            return Err(PrintError::Protocol(format!(
                "IPP message exceeds maximum attribute value limit ({MAX_IPP_DECODE_VALUES})"
            )));
        }
        total_values += 1;

        if name_len == 0 {
            let last_attr = current_group.attributes.last_mut().ok_or_else(|| {
                PrintError::Protocol(
                    "IPP additional attribute value (name-length 0) without preceding attribute".to_owned(),
                )
            })?;
            last_attr.values.push(value);
        } else {
            if total_attributes >= MAX_IPP_DECODE_ATTRIBUTES {
                return Err(PrintError::Protocol(format!(
                    "IPP message exceeds maximum attribute limit ({MAX_IPP_DECODE_ATTRIBUTES})"
                )));
            }
            total_attributes += 1;
            current_group.attributes.push(IppAttribute::single(name, value));
        }
    }

    if !saw_end {
        return Err(PrintError::Protocol(
            "IPP message missing end-of-attributes tag (0x03)".to_owned(),
        ));
    }

    let payload = bytes[pos..].to_vec();
    Ok((version, op_or_status, request_id, groups, payload))
}
