//! Astronomy Picture of the Day. **Broken upstream since at least 2026-11:**
//! the API returns HTTP 200 with NASA's logo as the "image" for every date.
//! It is an optional source that only becomes usable again when responses
//! pass validation.

use chrono::NaiveDate;
use serde::Deserialize;
use url::Url;

use crate::SourceError;
use crate::model::{Candidate, Credit, Rights, SourceKind, clean_credit, clean_text, https};
use crate::validate;

pub const API: &str = "https://api.nasa.gov/planetary/apod";
pub const DEMO_KEY: &str = "DEMO_KEY";

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub date: NaiveDate,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub explanation: String,
    pub url: Option<String>,
    pub hdurl: Option<String>,
    pub media_type: String,
    pub copyright: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiError {
    pub code: Option<u16>,
    pub msg: Option<String>,
}

/// Parse a single entry or a date-range array.
pub fn parse(json: &str) -> Result<Vec<Entry>, SourceError> {
    if let Ok(e) = serde_json::from_str::<ApiError>(json) {
        if let (Some(code), Some(msg)) = (e.code, e.msg) {
            return Err(SourceError::Api(format!("APOD {code}: {msg}")));
        }
    }
    if json.trim_start().starts_with('[') {
        serde_json::from_str(json).map_err(|e| SourceError::Parse(format!("apod: {e}")))
    } else {
        serde_json::from_str::<Entry>(json)
            .map(|e| vec![e])
            .map_err(|e| SourceError::Parse(format!("apod: {e}")))
    }
}

pub fn page_url(date: NaiveDate) -> Url {
    Url::parse(&format!(
        "https://apod.nasa.gov/apod/ap{}.html",
        date.format("%y%m%d")
    ))
    .expect("valid url")
}

impl Entry {
    pub fn to_candidate(&self) -> Result<Candidate, SourceError> {
        if self.media_type != "image" {
            return Err(SourceError::Rejected(format!(
                "APOD {} is a {}",
                self.date, self.media_type
            )));
        }
        validate::check_title(&self.title)?;
        let raw = self
            .hdurl
            .as_deref()
            .or(self.url.as_deref())
            .ok_or_else(|| SourceError::Rejected("no image URL".into()))?;
        let image_url = https(raw).map_err(|e| SourceError::Parse(e.to_string()))?;
        validate::check_url(&image_url)?;
        let credit = self
            .copyright
            .as_deref()
            .map(clean_credit)
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "NASA / Public domain".into());
        let rights = if self.copyright.is_some() {
            Rights::ThirdParty
        } else {
            Rights::NasaPublicDomain
        };
        Ok(Candidate {
            id: format!("apod:{}", self.date),
            credit: Credit {
                title: clean_text(&self.title),
                credit,
                rights,
                source: SourceKind::Apod,
                source_url: page_url(self.date),
                date: Some(self.date),
                description: Some(clean_text(&self.explanation)),
            },
            image_url,
            expected_bytes: None,
            dims: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todays_logo_placeholder_is_rejected() {
        let e = parse(include_str!(
            "../tests/fixtures/apod/logo_placeholder_2026-11-28.json"
        ))
        .unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].media_type, "image", "upstream claims it is an image");
        assert!(matches!(e[0].to_candidate(), Err(SourceError::Rejected(_))));
    }

    #[test]
    fn every_entry_in_the_range_is_rejected() {
        let e = parse(include_str!(
            "../tests/fixtures/apod/logo_placeholder_range.json"
        ))
        .unwrap();
        assert_eq!(e.len(), 3);
        assert!(e.iter().all(|x| x.to_candidate().is_err()));
    }

    #[test]
    fn future_date_is_an_api_error() {
        match parse(include_str!("../tests/fixtures/apod/future_date_400.json")) {
            Err(SourceError::Api(m)) => assert!(m.contains("Date must be between")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_real_entry_is_accepted_with_cleaned_credit() {
        let json = r#"{"date":"2024-01-15","title":"Orion","explanation":"A  nebula.","url":"http://apod.nasa.gov/apod/image/2401/o_1024.jpg","hdurl":"https://apod.nasa.gov/apod/image/2401/o.jpg","media_type":"image","copyright":"\nJane Doe\n"}"#;
        let c = parse(json).unwrap()[0].to_candidate().unwrap();
        assert_eq!(c.credit.credit, "Jane Doe");
        assert_eq!(c.credit.rights, Rights::ThirdParty);
        assert!(c.image_url.path().ends_with("o.jpg"), "prefers hdurl");
        assert_eq!(
            c.credit.source_url.as_str(),
            "https://apod.nasa.gov/apod/ap240115.html"
        );
    }

    #[test]
    fn videos_are_rejected() {
        let json = r#"{"date":"2024-01-16","title":"Launch","url":"https://www.youtube.com/embed/x","media_type":"video"}"#;
        assert!(parse(json).unwrap()[0].to_candidate().is_err());
    }
}
