use super::*;

#[test]
fn byte_exact_reply_even_if_outer_digest_is_recomputed() -> Result<()> {
    let peer = json!({"nonce":"local-1","parent":[1,"start","p"],"child":[2,"start","w"]});
    let body = json!({"ready":true});
    let bytes = frame(&peer, 0, true, &body)?;
    check_reply(&peer, 0, &body, &bytes)?;
    assert_eq!(record(&bytes)?["sha256"], hash(&bytes));
    for changed in [
        frame(&peer, 1, true, &body)?,
        frame(&peer, 0, false, &body)?,
        frame(&json!({"nonce":"local-2"}), 0, true, &body)?,
        frame(&peer, 0, true, &json!({"ready":true,"extra":0}))?,
        frame(&peer, 0, true, &json!({"ready":false}))?,
    ] {
        assert_eq!(record(&changed)?["sha256"], hash(&changed));
        assert!(check_reply(&peer, 0, &body, &changed).is_err());
    }
    // A second binary header is not UTF-8 JSON. Reject invalid framing
    // before requiring a text record or comparing the expected reply.
    for changed in [
        [bytes.clone(), bytes.clone()].concat(),
        bytes[1..].to_vec(),
        bytes[..bytes.len() - 1].to_vec(),
        framed(&[0xff])?,
    ] {
        assert!(record(&changed).is_err());
        assert!(check_reply(&peer, 0, &body, &changed).is_err());
    }
    let text = std::str::from_utf8(&bytes[4..])?;
    for alternate in [
        r#""version":1,"version":1"#,
        r#""version":1.0"#,
        r#""version":1e999999"#,
        r#""version":18446744073709551616"#,
    ] {
        let encoded = text.replace(r#""version":1"#, alternate);
        assert!(check_reply(&peer, 0, &body, &framed(encoded.as_bytes())?).is_err());
    }
    assert_eq!(framed(&vec![0; MAX_BODY])?.len(), 1 << 20);
    assert!(framed(&vec![0; MAX_BODY + 1]).is_err());
    assert!(framed(&[]).is_err());
    Ok(())
}

#[test]
fn independent_launch_and_time_checks_reject_crossed_boundaries() -> Result<()> {
    let one = registration(71, u64::MAX, 1)?;
    let two = registration(71, u64::MAX, 1)?;
    assert_ne!(one["binding"]["clock"], two["binding"]["clock"]);
    assert_ne!(one["coordinator"], two["coordinator"]);
    assert_eq!(decimal(&one["ecs"])?, u64::MAX);
    assert!(decimal(&json!("18446744073709551616")).is_err());
    assert!(decimal(&json!("0007")).is_err());
    let mut messages = Messages::default();
    messages[1] = boot_request(&one, &one, 10);
    timing(1, &messages[1], 10, 10, 10)?;
    assert!(timing(1, &messages[1], 11, 12, 13).is_err());
    assert_eq!(proof::reply(&messages, 1)?["H"], "8000000010");
    messages[1] = boot_request(&one, &two, 10);
    assert!(proof::reply(&messages, 1).is_err());
    messages[1] = boot_request(&one, &one, u64::MAX);
    assert!(proof::reply(&messages, 1).is_err());
    let select = select_request(
        &json!({"at_ns":"30"}),
        &json!({"committed_ns":19,"read_ns":22}),
        true,
    );
    timing(3, &select, 19, 30, 31)?;
    assert!(timing(3, &select, 20, 30, 31).is_err());
    assert!(timing(3, &select, 19, 29, 31).is_err());
    let finish = finish_request(
        &json!({"at_ns":"40"}),
        &json!({"committed_ns":33,"read_ns":41,"payload":null}),
    )?;
    assert!(timing(4, &finish, 31, 42, 43).is_err());
    Ok(())
}
