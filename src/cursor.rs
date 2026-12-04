use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Where a page of invoices ended: the due date and the id of its last invoice.
/// The next page is "everything after this point" in (due date, id) order.
#[derive(Debug, PartialEq)]
pub struct Cursor {
    pub due_date: String,
    pub id: String,
}

#[derive(Debug, PartialEq)]
pub struct InvalidCursor;

pub fn encode(cursor: &Cursor) -> String {
    URL_SAFE_NO_PAD.encode(format!("{}|{}", cursor.due_date, cursor.id))
}

pub fn decode(text: &str) -> Result<Cursor, InvalidCursor> {
    let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| InvalidCursor)?;
    let plain = String::from_utf8(bytes).map_err(|_| InvalidCursor)?;
    let (due_date, id) = plain.split_once('|').ok_or(InvalidCursor)?;
    if due_date.is_empty() || id.is_empty() {
        return Err(InvalidCursor);
    }
    Ok(Cursor {
        due_date: due_date.to_string(),
        id: id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor() -> Cursor {
        Cursor {
            due_date: String::from("2026-11-30"),
            id: String::from("abc"),
        }
    }

    #[test]
    fn a_cursor_survives_a_round_trip() {
        assert_eq!(decode(&encode(&cursor())), Ok(cursor()));
    }

    #[test]
    fn the_encoding_is_the_same_as_the_go_services() {
        assert_eq!(encode(&cursor()), "MjAyNi0xMS0zMHxhYmM");
    }

    #[test]
    fn bad_cursors_are_rejected() {
        let cases = [
            ("not base64", String::from("!!!")),
            ("no bar", URL_SAFE_NO_PAD.encode("2026-11-30abc")),
            ("empty id", URL_SAFE_NO_PAD.encode("2026-11-30|")),
            ("empty date", URL_SAFE_NO_PAD.encode("|abc")),
            (
                "not utf-8",
                URL_SAFE_NO_PAD.encode([0xff, b'|', b'a', b'b', b'c']),
            ),
        ];

        for (name, text) in cases {
            assert_eq!(decode(&text), Err(InvalidCursor), "case: {name}");
        }
    }
}
