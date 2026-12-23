use studio_cad::{CadError, check_step};

const HEADER: &str = "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\n\
    FILE_NAME('part','',(''),(''),'','','');\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\n";

fn with(entries: &str) -> String {
    format!("{HEADER}DATA;\n{entries}\nENDSEC;\nEND-ISO-10303-21;\n")
}

fn accepted(text: &str) -> bool {
    match check_step(text.as_bytes()) {
        Ok(()) => true,
        Err(CadError::Step(_)) => false,
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn ordinary_entries_are_accepted() {
    for entry in [
        "#1=POINT('',(0.,1.E-3,-2));",
        "#1=A($,*,.T.,\"0F\",'it''s');#2=(B()C(#1));",
        "/* a; comment */ #1 = A ( ) ;",
        "#1=A(#2);\n#2=B(+.5,1e5);",
        "#1=A('part/one','C: drive','a..b','10:1','2 / 3');",
    ] {
        assert!(accepted(&with(entry)), "{entry}");
    }
}

#[test]
fn anything_outside_the_file_is_refused() {
    for entry in [
        "#1=EXTERNAL_SOURCE('part');",
        "#1=APPLIED_EXTERNAL_IDENTIFICATION_ASSIGNMENT();",
        "#1=DOCUMENT_FILE('part');",
        "#1=(A()DOCUMENT());",
        "#1=A(REFERENCE);",
        "#1=A(ANCHOR);",
        "#1=A('/etc/part');",
        "#1=A('\\\\server\\part');",
        "#1=A('./part');",
        "#1=A('..\\part');",
        "#1=A('c:/part');",
        "#1=A('D:\\part');",
        "#1=A('https://example.com');",
        "#1=A('x-app.v+1://part');",
        "#1=A('File:part');",
    ] {
        assert!(!accepted(&with(entry)), "{entry}");
    }
}

#[test]
fn incomplete_or_malformed_files_are_refused() {
    let good = with("#1=A();");
    assert!(accepted(&good));
    for (from, to) in [
        ("ISO-10303-21;\nHEADER", "HEADER"),
        ("FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\n", ""),
        ("FILE_SCHEMA(", "FILE_NAME("),
        ("FILE_SCHEMA(", "FILE_POPULATION("),
        ("DATA;", "DATA('extra');"),
        ("ENDSEC;\nDATA;", "ENDSEC;\nANCHOR;\nENDSEC;\nDATA;"),
        ("#1=A();", ""),
        ("#1=A();", "#0=A();"),
        ("#1=A();", "#00000000001=A();"),
        ("#1=A();", "#2147483648=A();"),
        ("#1=A();", "#1=A();#1=B();"),
        ("#1=A();", "#1=A(#2);"),
        ("#1=A();", "#1=A;"),
        ("#1=A();", "#1=A-B();"),
        ("#1=A();", "A();"),
        ("#1=A();", "#1=A(();"),
        ("#1=A();", "#1=A());"),
        ("#1=A();", "#1=A();;"),
        ("#1=A();", "#1=a();"),
        ("#1=A();", "#1=A('open);"),
        ("#1=A();", "#1=A(\"0G\");"),
        ("#1=A();", "#1=A(.T);"),
        ("#1=A();", "#1=A(+);"),
        ("#1=A();", "#1=A(!X);"),
        ("#1=A();", "#1=A(); /* open"),
        ("#1=A();", "#1=A('caf\u{e9}');"),
        ("#1=A();", "#1=A('zero\0');"),
        ("END-ISO-10303-21;", ""),
        ("END-ISO-10303-21;", "END-ISO-10303-21"),
        ("END-ISO-10303-21;", "END-ISO-10303-21;DATA;"),
        ("END-ISO-10303-21;", "DATA;#2=A();ENDSEC;END-ISO-10303-21;"),
    ] {
        assert!(good.contains(from), "{from}");
        assert!(!accepted(&good.replacen(from, to, 1)), "{from:?} -> {to:?}");
    }
    assert!(!accepted(""));
    // Every shortened file is missing something, except when only the last line break is gone.
    for end in 0..good.len() - 1 {
        assert!(!accepted(&good[..end]), "{end}");
    }
}

#[test]
fn size_limits_are_exact() {
    let nested = |depth: usize| with(&format!("#1=A{}{};", "(".repeat(depth), ")".repeat(depth)));
    assert!(accepted(&nested(32)) && !accepted(&nested(33)));
    let long = |length: usize| with(&format!("#1=A('{}');", "x".repeat(length - 2)));
    assert!(accepted(&long(16_384)) && !accepted(&long(16_385)));
    // The number, equals sign, name and brackets take five places.
    let wide = |values: usize| with(&format!("#1=A({});", "$".repeat(values)));
    assert!(accepted(&wide(8191 - 5)) && !accepted(&wide(8192 - 5)));
    let many = |entries: usize| {
        let entries: String = (1..=entries).map(|id| format!("#{id}=A();")).collect();
        with(&entries)
    };
    assert!(accepted(&many(160_000)) && !accepted(&many(160_001)));
}
