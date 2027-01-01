//! Creates the synthetic test inputs for tests/ports.py in its private directory.
use fateloom::sheet::{Body, Col, Row, Sheet, Sheets, Val};
fn main() -> std::io::Result<()> {
    for (name, values) in [
        ("base", [0, 0, 0, 42]),
        ("A", [7, 0, 1, 42]),
        ("B", [0, 8, 2, 42]),
        ("picked", [7, 8, 2, 42]),
        ("D", [9, 8, 2, 42]),
    ] {
        let cols = (0..4)
            .map(|i| Col {
                name: Some(format!("Field{i}")),
                type_name: Some("u32".into()),
                flags: 0,
                size: 4,
                off: 32 + 4 * i,
            })
            .collect();
        let row = Row {
            key: Some("Key".into()),
            labelled: true,
            f12: 1,
            f14: 0,
            line: 10,
            gaps: vec![],
            cells: values
                .into_iter()
                .map(|x: u32| Val::Bytes(x.to_le_bytes().to_vec()))
                .collect(),
        };
        let sheet = Sheet {
            date: 20260101,
            kind: 1,
            name: "Test".into(),
            row_size: 48,
            cols,
            d30: 0,
            d34: 0,
            d38: 0,
            body: Body::Rows(vec![row]),
        };
        let bytes = Sheets {
            extra: [0; 16],
            sheets: vec![sheet],
        }
        .write()
        .unwrap()
        .write();
        let mut file = std::fs::File::create_new(format!("{name}.bin"))?;
        std::io::Write::write_all(&mut file, &bytes)?;
    }
    Ok(())
}
