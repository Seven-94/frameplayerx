//! SOAP as UPnP control uses it: an action and its arguments in, its answer
//! or an error out.

use fp_core::xml;

/// An action a casting app calls.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Call {
    pub(super) action: String,
    args: Vec<(String, String)>,
}

impl Call {
    /// Reads the action `header` (`SOAPACTION`) names from `body`.
    pub(super) fn parse(header: &str, body: &str) -> Option<Call> {
        let (_, action) = header.trim().trim_matches('"').rsplit_once('#')?;
        let doc = xml::parse(body).ok()?;
        let call = doc.find("Body")?.child(action)?;
        Some(Call {
            action: call.name.clone(),
            args: call
                .children
                .iter()
                .map(|a| (a.name.clone(), a.text.clone()))
                .collect(),
        })
    }

    /// An argument, trimmed; empty when the app left it out.
    pub(super) fn arg(&self, name: &str) -> &str {
        self.args
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v.trim())
    }
}

/// Why an action was not carried out: a UPnP error code and its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fault(pub(super) u16, pub(super) &'static str);

impl Fault {
    pub(super) const INVALID_ACTION: Fault = Fault(401, "Invalid Action");
    pub(super) const INVALID_ARGS: Fault = Fault(402, "Invalid Args");
    pub(super) const NOT_AUTHORIZED: Fault = Fault(606, "Action not authorized");
    pub(super) const WRONG_STATE: Fault = Fault(701, "Transition not available");
    pub(super) const LOCKED: Fault = Fault(705, "Transport is locked");
    pub(super) const SEEK_MODE: Fault = Fault(710, "Seek mode not supported");
    pub(super) const NOT_VIDEO: Fault = Fault(714, "Illegal MIME-type");
    pub(super) const NOT_FOUND: Fault = Fault(716, "Resource not found");
    pub(super) const SPEED: Fault = Fault(717, "Play speed not supported");
}

const ENVELOPE: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
    <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
    s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>";
const END: &str = "</s:Body></s:Envelope>";

/// The answer to `action` of the service type `service`.
pub(super) fn answer(service: &str, action: &str, out: &[(&str, String)]) -> String {
    let mut body = format!("{ENVELOPE}<u:{action}Response xmlns:u=\"{service}\">");
    for (name, value) in out {
        body += &format!("<{name}>{}</{name}>", xml::escape(value));
    }
    body + &format!("</u:{action}Response>{END}")
}

pub(super) fn fault(Fault(code, text): Fault) -> String {
    format!(
        "{ENVELOPE}<s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring>\
         <detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\">\
         <errorCode>{code}</errorCode><errorDescription>{text}</errorDescription>\
         </UPnPError></detail></s:Fault>{END}"
    )
}

/// `H:MM:SS`, as UPnP writes a time.
pub(super) fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Seconds of `H:MM:SS`, with or without a fraction.
pub(super) fn parse_clock(text: &str) -> Option<f64> {
    let mut seconds = 0.0;
    let mut parts = 0;
    for part in text.trim().split(':') {
        let v: f64 = part.parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + v;
        parts += 1;
    }
    (parts == 3).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_and_its_arguments() {
        let body = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:SetAVTransportURI xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><InstanceID>0</InstanceID><CurrentURI>http://192.168.1.4/a.mp4?x=1&amp;y=2</CurrentURI><CurrentURIMetaData>&lt;DIDL-Lite&gt;&lt;/DIDL-Lite&gt;</CurrentURIMetaData></u:SetAVTransportURI></s:Body></s:Envelope>"#;
        let header = "\"urn:schemas-upnp-org:service:AVTransport:1#SetAVTransportURI\"";
        let call = Call::parse(header, body).unwrap();
        assert_eq!(call.action, "SetAVTransportURI");
        assert_eq!(call.arg("CurrentURI"), "http://192.168.1.4/a.mp4?x=1&y=2");
        assert_eq!(call.arg("CurrentURIMetaData"), "<DIDL-Lite></DIDL-Lite>");
        assert_eq!(call.arg("Speed"), "");
        // The header names another action than the body holds.
        assert_eq!(Call::parse("\"urn:x#Play\"", body), None);
        assert_eq!(Call::parse("Play", body), None);
        assert_eq!(Call::parse(header, "not xml"), None);
    }

    #[test]
    fn answers_escape_what_they_carry() {
        let out = answer("urn:x", "GetMediaInfo", &[("CurrentURI", "a&b".into())]);
        assert!(out.contains("<u:GetMediaInfoResponse xmlns:u=\"urn:x\">"));
        assert!(out.contains("<CurrentURI>a&amp;b</CurrentURI>"));
        let doc = xml::parse(&fault(Fault::WRONG_STATE)).unwrap();
        assert_eq!(doc.find("errorCode").unwrap().text, "701");
    }

    #[test]
    fn times_both_ways() {
        assert_eq!(clock(3723.9), "1:02:03");
        assert_eq!(clock(-1.0), "0:00:00");
        assert_eq!(clock(f64::NAN), "0:00:00");
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock("00:00:10.500"), Some(10.5));
        for bad in ["", "12", "1:2", "a:b:c", "-1:00:00", "1:2:3:4", "NaN:0:0"] {
            assert_eq!(parse_clock(bad), None, "{bad}");
        }
    }
}
