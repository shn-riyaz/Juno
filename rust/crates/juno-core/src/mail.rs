//! Saved emails as passages: .eml (the internet's own format) and .msg (Outlook's). The first passage starts with who
//! wrote to whom, when and about what; attachments are named, not read.

use std::collections::HashMap;
use std::io::Read as _;

use mail_parser::{AddressList, MessageParser};

use crate::extract::{chunk_units, clean, failed, ExtractError, Loc, Passage};

const MAX_BODY: u64 = 8 * 1024 * 1024;

#[derive(Default)]
struct Mail {
    subject: String,
    from: String,
    to: String,
    date: String,
    body: String,
    attachments: Vec<String>,
}

fn people(list: Option<AddressList>) -> String {
    let Some(list) = list else { return String::new() };
    let named: Vec<String> = list
        .mailboxes()
        .map(|a| match (a.name(), a.address()) {
            (Some(name), Some(at)) => format!("{name} <{at}>"),
            (name, at) => name.or(at).unwrap_or("").to_string(),
        })
        .filter(|p| !p.is_empty())
        .take(30)
        .collect();
    named.join(", ")
}

fn eml(path: &str) -> Result<Mail, ExtractError> {
    let bytes = std::fs::read(path).map_err(failed)?;
    let message = MessageParser::default().parse(&bytes).ok_or_else(|| failed("This email could not be read"))?;
    Ok(Mail {
        subject: message.subject().unwrap_or("").to_string(),
        from: people(message.from()),
        to: people(message.to()),
        date: message.date().map(|d| d.to_rfc3339().chars().take(16).collect::<String>().replace('T', " ")).unwrap_or_default(),
        body: message.text_bodies().collect::<Vec<_>>().join("\n\n"), // an HTML one is made text
        attachments: message.attachments().filter_map(|a| a.attachment_name().map(String::from)).collect(),
    })
}

/// Outlook's .msg: a compound file whose streams are named by property (MS-OXMSG). 001F is UTF-16 text, 001E old text.
fn msg(path: &str) -> Result<Mail, ExtractError> {
    let mut file = cfb::open(path).map_err(failed)?;
    let mut text = |property: &str| -> String {
        for (kind, wide) in [("001F", true), ("001E", false)] {
            let Ok(stream) = file.open_stream(format!("/__substg1.0_{property}{kind}")) else { continue };
            let mut bytes = vec![];
            if stream.take(MAX_BODY).read_to_end(&mut bytes).is_err() {
                continue;
            }
            let found = if wide {
                String::from_utf16_lossy(&bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>())
            } else {
                crate::extract::decode(&bytes)
            };
            let found = found.trim_matches('\0').to_string();
            if !found.trim().is_empty() {
                return found;
            }
        }
        String::new()
    };
    let (name, address) = (text("0C1A"), text("5D01"));
    let from = if !address.is_empty() && address != name { format!("{name} <{address}>") } else { name };
    let (subject, to, body) = (text("0037"), text("0E04"), text("1000"));
    let headers = text("007D");
    let date = headers.lines().find_map(|l| l.strip_prefix("Date:")).unwrap_or("").trim().to_string();
    let folders: Vec<String> = file
        .read_root_storage()
        .map(|e| e.name().to_string())
        .filter(|n| n.starts_with("__attach"))
        .collect();
    let mut attachments = vec![];
    for folder in folders {
        for property in ["3707001F", "3704001F"] {
            let Ok(stream) = file.open_stream(format!("/{folder}/__substg1.0_{property}")) else { continue };
            let mut bytes = vec![];
            if stream.take(4096).read_to_end(&mut bytes).is_ok() {
                attachments.push(String::from_utf16_lossy(&bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).trim_matches('\0').to_string());
                break;
            }
        }
    }
    Ok(Mail { subject, from, to, date, body, attachments })
}

pub fn passages(path: &str) -> Result<Vec<Passage>, ExtractError> {
    let mail = if path.to_lowercase().ends_with(".msg") { msg(path)? } else { eml(path)? };
    let mut lines = vec![];
    for (label, value) in [("Subject", &mail.subject), ("From", &mail.from), ("To", &mail.to), ("Date", &mail.date), ("Attachments", &mail.attachments.join(", "))] {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if !value.is_empty() {
            lines.push(format!("{label}: {value}"));
        }
    }
    if lines.is_empty() && mail.body.trim().is_empty() {
        return Err(failed("No text in this email"));
    }
    lines.push(String::new());
    lines.extend(clean(&mail.body).lines().map(|l| l.trim_end().to_string()));
    let units: Vec<(i64, String)> = lines.into_iter().enumerate().map(|(n, l)| (n as i64 + 1, l)).collect();
    Ok(chunk_units(&units, "text", "line", "end_line", &Loc::new(), &HashMap::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn emails_are_read_with_their_headers() {
        let folder = std::env::temp_dir().join(format!("juno-mail-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let eml = folder.join("a.eml");
        std::fs::write(
            &eml,
            "From: =?utf-8?q?Zo=C3=AB?= <zoe@example.com>\r\nTo: Sam <sam@example.com>\r\nSubject: =?utf-8?B?TGVhc2UgcmVuZXdhbA==?=\r\nDate: Tue, 3 Mar 2026 10:00:00 +0000\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>The rent is =E2=82=AC900.</p>\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"lease.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAA\r\n--b--\r\n",
        )
        .unwrap();
        let text = passages(&eml.to_string_lossy()).unwrap().iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("\n");
        for part in ["Subject: Lease renewal", "From: Zoë <zoe@example.com>", "Date: 2026-03-03 10:00", "Attachments: lease.pdf", "€900"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        let outlook = folder.join("b.msg");
        let mut file = cfb::create(&outlook).unwrap();
        for (property, value) in [("0037001F", "Budget"), ("0C1A001F", "Ana"), ("1000001F", "We have 42 pounds left.\r\nBye")] {
            let bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
            file.create_stream(format!("/__substg1.0_{property}")).unwrap().write_all(&bytes).unwrap();
        }
        file.flush().unwrap();
        drop(file);
        let text = passages(&outlook.to_string_lossy()).unwrap()[0].text.clone();
        assert!(text.contains("Subject: Budget") && text.contains("From: Ana") && text.contains("42 pounds"), "{text}");
        std::fs::write(folder.join("c.msg"), b"not a compound file").unwrap();
        assert!(passages(&folder.join("c.msg").to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
