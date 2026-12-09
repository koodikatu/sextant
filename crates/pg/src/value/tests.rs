use super::*;
use proptest::prelude::*;

/// Length-prefixed, as inside arrays and ranges.
fn field(raw: Option<&[u8]>) -> Vec<u8> {
    match raw {
        None => (-1_i32).to_be_bytes().to_vec(),
        Some(raw) => {
            let mut out = (raw.len() as i32).to_be_bytes().to_vec();
            out.extend_from_slice(raw);
            out
        }
    }
}

fn numeric_bytes(weight: i16, sign: u16, scale: i16, digits: &[i16]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((digits.len() as i16).to_be_bytes());
    out.extend(weight.to_be_bytes());
    out.extend(sign.to_be_bytes());
    out.extend(scale.to_be_bytes());
    for digit in digits {
        out.extend(digit.to_be_bytes());
    }
    out
}

fn array_bytes(dims: &[(i32, i32)], elements: &[Option<Vec<u8>>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((dims.len() as i32).to_be_bytes());
    out.extend(i32::from(elements.iter().any(Option::is_none)).to_be_bytes());
    out.extend(23_i32.to_be_bytes());
    for (len, lower) in dims {
        out.extend(len.to_be_bytes());
        out.extend(lower.to_be_bytes());
    }
    for element in elements {
        out.extend(field(element.as_deref()));
    }
    out
}

fn binary(ty: &Type, raw: &[u8]) -> Value {
    Decoder::new(ty).decode(Format::Binary, Some(raw))
}

fn text(ty: &Type, text: &str) -> Value {
    Decoder::new(ty).decode_text(Some(text))
}

fn utc(value: &Value) -> String {
    value.to_text(&TimeZone::UTC)
}

/// Decoding the binary form and the text form gives the same value, and its text form is
/// `expected`.
fn check(ty: &Type, raw: &[u8], expected: &str) {
    let from_binary = binary(ty, raw);
    assert!(
        !matches!(from_binary, Value::Unknown(_)),
        "{ty}: binary not decoded: {from_binary:?}"
    );
    assert_eq!(utc(&from_binary), expected, "{ty}");
    assert_eq!(
        format!("{:?}", text(ty, expected)),
        format!("{from_binary:?}"),
        "{ty}: text form decodes to another value"
    );
}

#[test]
fn decodes_scalars_in_both_formats() {
    check(&Type::BOOL, &[1], "t");
    check(&Type::BOOL, &[0], "f");
    check(&Type::INT2, &(-5_i16).to_be_bytes(), "-5");
    check(&Type::INT4, &i32::MIN.to_be_bytes(), "-2147483648");
    check(&Type::INT8, &i64::MAX.to_be_bytes(), "9223372036854775807");
    check(&Type::FLOAT4, &1.5_f32.to_be_bytes(), "1.5");
    check(&Type::FLOAT8, &f64::NEG_INFINITY.to_be_bytes(), "-Infinity");
    check(&Type::FLOAT8, &(-0.0_f64).to_be_bytes(), "-0");
    check(&Type::TEXT, "héllo".as_bytes(), "héllo");
    check(&Type::VARCHAR, b"", "");
    check(&Type::BPCHAR, b"ab  ", "ab  ");
    check(&Type::NAME, b"pg_class", "pg_class");
    check(&Type::BYTEA, &[0xde, 0xad, 0x00], "\\xdead00");
    check(&Type::DATE, &0_i32.to_be_bytes(), "2000-01-01");
    check(&Type::DATE, &i32::MAX.to_be_bytes(), "infinity");
    check(
        &Type::TIME,
        &3_600_000_001_i64.to_be_bytes(),
        "01:00:00.000001",
    );
    let mut timetz = 0_i64.to_be_bytes().to_vec();
    timetz.extend((-19_800_i32).to_be_bytes());
    check(&Type::TIMETZ, &timetz, "00:00:00+05:30");
    check(
        &Type::TIMESTAMP,
        &86_400_000_000_i64.to_be_bytes(),
        "2000-01-02 00:00:00",
    );
    check(
        &Type::TIMESTAMPTZ,
        &(-1_i64).to_be_bytes(),
        "1999-12-31 23:59:59.999999+00",
    );
    check(&Type::TIMESTAMPTZ, &i64::MIN.to_be_bytes(), "-infinity");
    let mut interval = 3_600_000_000_i64.to_be_bytes().to_vec();
    interval.extend(2_i32.to_be_bytes());
    interval.extend(14_i32.to_be_bytes());
    check(&Type::INTERVAL, &interval, "1 year 2 mons 2 days 01:00:00");
    check(
        &Type::UUID,
        &[
            0xa0, 0xee, 0xbc, 0x99, 0x9c, 0x0b, 0x4e, 0xf8, 0xbb, 0x6d, 0x6b, 0xb9, 0xbd, 0x38,
            0x0a, 0x11,
        ],
        "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
    );
    check(&Type::JSON, br#"{"a": [1, 2]}"#, r#"{"a": [1, 2]}"#);
    check(&Type::JSONB, b"\x01{\"a\": 1}", r#"{"a": 1}"#);
    check(
        &Type::INET,
        &[2, 24, 0, 4, 192, 168, 0, 1],
        "192.168.0.1/24",
    );
    check(&Type::INET, &[2, 32, 0, 4, 10, 0, 0, 1], "10.0.0.1");
    let mut v6 = vec![3, 64, 1, 16];
    v6.extend(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0).octets());
    check(&Type::CIDR, &v6, "2001:db8::/64");
    check(&Type::MACADDR, &[8, 0, 0x2b, 1, 2, 3], "08:00:2b:01:02:03");
    check(
        &Type::MACADDR8,
        &[8, 0, 0x2b, 1, 2, 3, 4, 5],
        "08:00:2b:01:02:03:04:05",
    );
}

#[test]
fn decodes_numerics_exactly() {
    let positive = 0x0000;
    let negative = 0x4000;
    let cases: [(i16, u16, i16, &[i16], &str); 10] = [
        (0, positive, 0, &[], "0"),
        (0, positive, 2, &[], "0.00"),
        (0, positive, 0, &[42], "42"),
        (1, negative, 2, &[1, 2345, 6700], "-12345.67"),
        (-1, positive, 4, &[5000], "0.5000"),
        (-2, positive, 6, &[1200], "0.000012"),
        (2, positive, 0, &[1], "100000000"),
        (0, positive, 1, &[1, 9999], "1.9"),
        (0, negative, 3, &[], "0.000"),
        (
            4,
            positive,
            8,
            &[1234, 5678, 9012, 3456, 7890, 1234, 5678],
            "12345678901234567890.12345678",
        ),
    ];
    for (weight, sign, scale, digits, expected) in cases {
        check(
            &Type::NUMERIC,
            &numeric_bytes(weight, sign, scale, digits),
            expected,
        );
    }
    check(&Type::NUMERIC, &numeric_bytes(0, 0xC000, 0, &[]), "NaN");
    check(
        &Type::NUMERIC,
        &numeric_bytes(0, 0xD000, 0, &[]),
        "Infinity",
    );
    check(
        &Type::NUMERIC,
        &numeric_bytes(0, 0xF000, 0, &[]),
        "-Infinity",
    );
    // Leading zero digits are tolerated, though PostgreSQL never sends them.
    check(&Type::NUMERIC, &numeric_bytes(1, positive, 0, &[0, 7]), "7");
    // Digits beyond the display scale are not shown, and a zero shows no sign.
    check(
        &Type::NUMERIC,
        &numeric_bytes(-3, negative, 2, &[1]),
        "0.00",
    );
    for bad in [
        numeric_bytes(0, 0x1234, 0, &[1]),
        numeric_bytes(0, positive, 0, &[10_000]),
        numeric_bytes(0, positive, -1, &[1]),
        vec![0, 1, 0],
    ] {
        assert!(
            matches!(binary(&Type::NUMERIC, &bad), Value::Unknown(_)),
            "{bad:?}"
        );
    }
}

#[test]
fn decodes_arrays_ranges_and_multiranges() {
    let int4 = |n: i32| Some(n.to_be_bytes().to_vec());
    let int4_array = Type::INT4_ARRAY;
    check(
        &int4_array,
        &array_bytes(&[(3, 1)], &[int4(1), None, int4(-3)]),
        "{1,NULL,-3}",
    );
    check(
        &int4_array,
        &array_bytes(&[(2, 0), (2, 1)], &[int4(1), int4(2), int4(3), int4(4)]),
        "[0:1][1:2]={{1,2},{3,4}}",
    );
    check(&int4_array, &array_bytes(&[], &[]), "{}");
    check(
        &Type::TEXT_ARRAY,
        &array_bytes(
            &[(3, 1)],
            &[
                Some(b"a b".to_vec()),
                Some(b"NULL".to_vec()),
                Some(b"x\"y".to_vec()),
            ],
        ),
        r#"{"a b","NULL","x\"y"}"#,
    );

    let mut range = vec![0x02];
    range.extend(field(Some(&1_i32.to_be_bytes())));
    range.extend(field(Some(&10_i32.to_be_bytes())));
    check(&Type::INT4_RANGE, &range, "[1,10)");
    check(&Type::INT4_RANGE, &[0x01], "empty");
    check(&Type::INT4_RANGE, &[0x08 | 0x10], "(,)");
    let mut tsrange = vec![0x02 | 0x04 | 0x10];
    tsrange.extend(field(Some(&0_i64.to_be_bytes())));
    check(&Type::TS_RANGE, &tsrange, r#"["2000-01-01 00:00:00",)"#);

    let mut multirange = 2_i32.to_be_bytes().to_vec();
    multirange.extend(field(Some(&range)));
    multirange.extend(field(Some(&[0x02 | 0x10, 0, 0, 0, 4, 0, 0, 0, 20])));
    check(&Type::INT4MULTI_RANGE, &multirange, "{[1,10),[20,)}");
    check(&Type::INT4MULTI_RANGE, &0_i32.to_be_bytes(), "{}");

    let range_array = Type::INT4_RANGE_ARRAY;
    check(
        &range_array,
        &array_bytes(&[(2, 1)], &[Some(range.clone()), Some(vec![0x01])]),
        r#"{"[1,10)",empty}"#,
    );
}

#[test]
fn domains_decode_as_their_base_type_and_enums_as_labels() {
    let domain = Type::new(
        "positive".into(),
        90_001,
        Kind::Domain(Type::INT4),
        "public".into(),
    );
    assert_eq!(binary(&domain, &7_i32.to_be_bytes()), Value::Int4(7));
    assert_eq!(text(&domain, "7"), Value::Int4(7));
    assert_eq!(Decoder::new(&domain).format(), Format::Binary);

    let mood = Type::new(
        "mood".into(),
        90_002,
        Kind::Enum(vec!["sad".into(), "happy".into()]),
        "public".into(),
    );
    assert_eq!(binary(&mood, b"happy"), Value::Enum("happy".into()));
    assert_eq!(text(&mood, "sad"), Value::Enum("sad".into()));

    let moods = Type::new("_mood".into(), 90_003, Kind::Array(mood), "public".into());
    assert_eq!(
        utc(&binary(
            &moods,
            &array_bytes(&[(1, 1)], &[Some(b"happy".to_vec())])
        )),
        "{happy}"
    );
}

#[test]
fn unknown_types_keep_the_servers_text() {
    let hstore = Type::new("hstore".into(), 90_004, Kind::Simple, "public".into());
    let decoder = Decoder::new(&hstore);
    assert_eq!(decoder.format(), Format::Text);
    assert_eq!(
        decoder.decode_text(Some(r#""a"=>"1""#)),
        Value::Unknown(r#""a"=>"1""#.into())
    );
    // Binary data of an unknown type can only be shown as hex.
    assert_eq!(
        decoder.decode(Format::Binary, Some(&[1, 2])),
        Value::Unknown("\\x0102".into())
    );
    assert_eq!(decoder.decode(Format::Binary, None), Value::Null);

    let point = Decoder::new(&Type::POINT);
    assert_eq!(
        point.decode_text(Some("(1,2)")),
        Value::Unknown("(1,2)".into())
    );

    let composite = Type::new(
        "pair".into(),
        90_005,
        Kind::Composite(Vec::new()),
        "public".into(),
    );
    assert_eq!(Decoder::new(&composite).format(), Format::Text);

    // Arrays and ranges of unknown types stay whole, as the server printed them.
    let boxes = Decoder::new(&Type::BOX_ARRAY);
    assert_eq!(boxes.format(), Format::Text);
    assert_eq!(
        boxes.decode_text(Some("{(1,1),(0,0);(2,2),(1,1)}")),
        Value::Unknown("{(1,1),(0,0);(2,2),(1,1)}".into())
    );
    let custom_range = Type::new(
        "pointrange".into(),
        90_006,
        Kind::Range(Type::POINT),
        "public".into(),
    );
    assert_eq!(Decoder::new(&custom_range).format(), Format::Text);
    assert!(matches!(
        text(&custom_range, "[\"(1,2)\",)"),
        Value::Unknown(_)
    ));
    let custom_multirange = Type::new(
        "pointmultirange".into(),
        90_007,
        Kind::Multirange(Type::POINT),
        "public".into(),
    );
    assert!(matches!(text(&custom_multirange, "{}"), Value::Unknown(_)));

    // Vectors print as space-separated lists, not array literals.
    assert_eq!(
        text(&Type::INT2_VECTOR, "1 2"),
        Value::Unknown("1 2".into())
    );
    assert_eq!(Decoder::new(&Type::OID_VECTOR).format(), Format::Text);
}

#[test]
fn malformed_data_becomes_unknown_instead_of_an_error() {
    let binary_cases: [(Type, &[u8]); 20] = [
        (Type::BOOL, &[]),
        (Type::INT4, &[1, 2]),
        (Type::INT8, &[0; 9]),
        (Type::FLOAT8, &[0; 4]),
        (Type::TIME, &(-1_i64).to_be_bytes()),
        (Type::TIMETZ, &[0; 8]),
        (Type::INTERVAL, &[0; 15]),
        (Type::UUID, &[0; 15]),
        (Type::JSONB, b"{}"),
        (Type::JSONB, b""),
        (Type::INET, &[9, 32, 0, 4, 1, 2, 3, 4]),
        (Type::INET, &[2, 33, 0, 4, 1, 2, 3, 4]),
        (Type::INET, &[2, 32, 0, 16, 1, 2, 3, 4]),
        (Type::MACADDR, &[1; 5]),
        (Type::INT4_ARRAY, &[0, 0, 0, 1]),
        (
            Type::INT4_ARRAY,
            &[
                0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 23, 0x7f, 0, 0, 0, 0, 0, 0, 1,
            ],
        ),
        (Type::INT4_RANGE, &[]),
        (Type::INT4_RANGE, &[0x02, 0, 0, 0, 4, 0, 0, 0, 1]),
        (Type::INT4MULTI_RANGE, &[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]),
        (Type::DATE, &[0, 0, 0, 0, 0]),
    ];
    for (ty, raw) in binary_cases {
        assert!(
            matches!(binary(&ty, raw), Value::Unknown(_)),
            "{ty}: {raw:?}"
        );
    }
    let text_cases = [
        (Type::BOOL, "true"),
        (Type::INT2, "70000"),
        (Type::NUMERIC, "1,5"),
        (Type::FLOAT4, "x"),
        (Type::BYTEA, "\\001"),
        (Type::BYTEA, "\\x0"),
        (Type::BYTEA, "\\xzz"),
        (Type::DATE, "01/02/2024"),
        (Type::TIMESTAMPTZ, "2024-01-02 03:04:05 PST"),
        (Type::INTERVAL, "P1D"),
        (Type::UUID, "x"),
        (Type::INET, "x"),
        (Type::MACADDR, "x"),
        (Type::INT4_ARRAY, "{1,x}"),
        (Type::INT4_ARRAY, "{1"),
        (Type::INT4_RANGE, "[1,x)"),
        (Type::INT4MULTI_RANGE, "{[1,x)}"),
    ];
    for (ty, input) in text_cases {
        assert_eq!(text(&ty, input), Value::Unknown(input.into()), "{ty}");
    }
    // Invalid UTF-8 is replaced, not rejected.
    assert_eq!(
        Decoder::new(&Type::TEXT).decode(Format::Text, Some(&[0x61, 0xff])),
        Value::Text("a\u{fffd}".into())
    );
}

#[test]
fn every_known_type_reads_binary() {
    for ty in [
        Type::BOOL,
        Type::NUMERIC,
        Type::TIMESTAMPTZ,
        Type::JSONB,
        Type::MACADDR8,
        Type::TEXT_ARRAY,
        Type::TSTZ_RANGE,
        Type::DATEMULTI_RANGE,
    ] {
        assert_eq!(Decoder::new(&ty).format(), Format::Binary, "{ty}");
    }
}

#[test]
fn resolves_session_time_zones() {
    assert_eq!(resolve_time_zone("UTC"), Some(TimeZone::UTC));
    assert_eq!(resolve_time_zone(" gmt "), Some(TimeZone::UTC));
    let instant = TimestampTz::from_pg_micros(0);
    let offset = |name: &str| resolve_time_zone(name).map(|zone| instant.offset_in(&zone));
    // PostgreSQL reports `SET TIME ZONE INTERVAL '+05:30' HOUR TO MINUTE` like this.
    assert_eq!(offset("<+05:30>-05:30"), Some(19_800));
    // POSIX counts the other way: `UTC+3` is three hours west.
    assert_eq!(offset("UTC+3"), Some(-10_800));
    assert_eq!(offset("EST5EDT,M3.2.0,M11.1.0"), Some(-18_000));
    assert_eq!(offset("<-01:02:03>+01:02:03"), Some(-3_723));
    assert_eq!(resolve_time_zone("<+05:30-05:30"), None);
    assert_eq!(resolve_time_zone("Not/AZone"), None);
}

proptest! {
    #[test]
    fn binary_and_text_forms_agree_on_dates_and_times(
        days: i32,
        micros: i64,
        months: i32,
        time in 0..=86_400_000_000_i64,
        zone in -57_599..57_600_i32,
    ) {
        let mut interval = micros.to_be_bytes().to_vec();
        interval.extend(days.to_be_bytes());
        interval.extend(months.to_be_bytes());
        let mut timetz = time.to_be_bytes().to_vec();
        timetz.extend(zone.to_be_bytes());
        for (ty, raw) in [
            (Type::DATE, days.to_be_bytes().to_vec()),
            (Type::TIMESTAMP, micros.to_be_bytes().to_vec()),
            (Type::INTERVAL, interval),
            (Type::TIME, time.to_be_bytes().to_vec()),
            (Type::TIMETZ, timetz),
        ] {
            let value = binary(&ty, &raw);
            prop_assert!(!matches!(value, Value::Unknown(_)), "{} {:?}", ty, value);
            prop_assert_eq!(&text(&ty, &utc(&value)), &value);
        }
    }

    #[test]
    fn binary_and_text_forms_agree_on_instants(
        micros in -211_813_488_000_000_000_i64..9_214_646_400_000_000_000,
    ) {
        let value = binary(&Type::TIMESTAMPTZ, &micros.to_be_bytes());
        prop_assert_eq!(text(&Type::TIMESTAMPTZ, &utc(&value)), value);
    }

    #[test]
    fn binary_and_text_forms_agree_on_numerics(
        weight in -20..20_i16,
        negative: bool,
        scale in 0..40_i16,
        digits in proptest::collection::vec(0..10_000_i16, 0..12),
    ) {
        let sign = if negative { 0x4000 } else { 0 };
        let value = binary(&Type::NUMERIC, &numeric_bytes(weight, sign, scale, &digits));
        let Value::Numeric(numeric) = &value else {
            return Err(TestCaseError::fail(format!("{value:?}")));
        };
        let fraction = numeric.as_str().split_once('.').map_or(0, |(_, f)| f.len());
        prop_assert_eq!(fraction, scale as usize);
        prop_assert_eq!(text(&Type::NUMERIC, &utc(&value)), value);
    }

    #[test]
    fn binary_and_text_forms_agree_on_floats_and_addresses(
        double: f64,
        real: f32,
        bytes: [u8; 16],
        bits: u8,
        v6: bool,
    ) {
        for (ty, raw) in [
            (Type::FLOAT8, double.to_be_bytes().to_vec()),
            (Type::FLOAT4, real.to_be_bytes().to_vec()),
        ] {
            let value = binary(&ty, &raw);
            prop_assert_eq!(utc(&text(&ty, &utc(&value))), utc(&value));
        }
        let (family, len, max) = if v6 { (3, 16, 128) } else { (2, 4, 32) };
        let mut inet = vec![family, bits % (max + 1), 0, len];
        inet.extend(&bytes[..usize::from(len)]);
        for ty in [Type::INET, Type::CIDR] {
            let value = binary(&ty, &inet);
            prop_assert_eq!(text(&ty, &utc(&value)), value);
        }
    }

    #[test]
    fn binary_and_text_forms_agree_on_arrays(
        items in proptest::collection::vec(proptest::option::of(".*"), 0..6),
        lower_bound in -3..3_i32,
    ) {
        let elements: Vec<Option<Vec<u8>>> =
            items.iter().map(|item| item.as_ref().map(|s| s.as_bytes().to_vec())).collect();
        let dims: &[(i32, i32)] = if items.is_empty() { &[] } else { &[(items.len() as i32, lower_bound)] };
        let value = binary(&Type::TEXT_ARRAY, &array_bytes(dims, &elements));
        prop_assert!(matches!(value, Value::Array(_)));
        prop_assert_eq!(text(&Type::TEXT_ARRAY, &utc(&value)), value);
    }
}

#[test]
fn rows_request_each_column_in_its_decoders_format() {
    let hstore = Type::new("hstore".into(), 16_385, Kind::Simple, "public".into());
    let columns = vec![
        Decoder::new(&Type::INT4),
        Decoder::new(&hstore),
        Decoder::new(&Type::POINT_ARRAY),
        Decoder::new(&Type::TIMESTAMPTZ),
    ];
    let formats = requested_formats(&columns);
    assert_eq!(
        formats,
        [Format::Binary, Format::Text, Format::Text, Format::Binary]
    );

    let decoder = RowDecoder { columns, formats };
    let driver: Vec<_> = decoder
        .result_formats()
        .map(|format| format!("{format:?}"))
        .collect();
    assert_eq!(driver, ["Binary", "Text", "Text", "Binary"]);
    assert_eq!(decoder.result_formats().len(), 4);
    assert_eq!(decoder.columns()[1].format(), Format::Text);
}
