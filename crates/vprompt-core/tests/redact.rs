use vprompt_core::redact::redact;

fn assert_masked(input: &str, secret: &str) {
    let out = redact(input);
    assert!(!out.contains(secret), "secret leaked: {out}");
    assert!(out.contains("***"), "no mask marker: {out}");
    assert_eq!(redact(&out), out, "not idempotent for: {input}");
}

#[test]
fn masks_known_secret_shapes() {
    let proj = format!("sk-proj-{}", "AbC1".repeat(10));
    let out = redact(&format!("key {proj} end"));
    assert_eq!(out, "key *** end");

    let sk = format!("sk-{}", "a1B2".repeat(12));
    assert_eq!(redact(&format!("use {sk} now")), "use *** now");

    let ghp = format!("ghp_{}", "x9".repeat(18));
    assert_eq!(redact(&format!("tok={ghp}!")), "tok=***!");
    let pat = format!("github_pat_{}", "Ab1_".repeat(10));
    assert_eq!(redact(&format!("a {pat} b")), "a *** b");

    let aws = format!("AKIA{}", "Q7".repeat(8));
    assert_eq!(redact(&format!("id {aws} ok")), "id *** ok");

    let slack = format!("xoxb-{}-{}", "1234567890", "abcDEF123456");
    assert_eq!(redact(&format!("s {slack} e")), "s *** e");

    let jwt = format!("eyJ{}.{}.{}", "a".repeat(20), "b".repeat(20), "c".repeat(20));
    let out = redact(&format!("Authorization: Bearer {jwt}\nnext"));
    assert_eq!(out, "Authorization: Bearer ***\nnext");

    assert_eq!(redact("login password=hunter2 done"), "login password=*** done");
    let out = redact(r#"{"api_key": "abcdef123456", "x": 1}"#);
    assert!(!out.contains("abcdef123456"), "{out}");
    assert!(out.contains(r#""x": 1"#), "{out}");
    let out = redact(&format!("OPENAI_API_KEY={}", "zz".repeat(10)));
    assert_eq!(out, "OPENAI_API_KEY=***");

    let pem = format!(
        "before\n-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\nafter",
        "MIIE".repeat(20)
    );
    assert_eq!(redact(&pem), "before\n***\nafter");

    assert_eq!(
        redact("postgres://u:p@host/db"),
        "postgres://***@host/db"
    );
}

#[test]
fn keeps_code_names() {
    let sha = "a".repeat(20) + &"1b".repeat(10);
    let text = format!(
        "password_field token_count api_key_env def get_secret(): commit {sha}"
    );
    assert_eq!(redact(&text), text);
    for code in [
        "token: Option<String>",
        "secret: String,",
        "let password = get_password();",
        r#"api_key = os.environ["OPENAI_API_KEY"]"#,
        "password: Option<String>",
        "self.token = self.load_token()",
        "token_count: 100000",
    ] {
        assert_eq!(redact(code), code);
    }
    assert_eq!(redact("short password=abc"), "short password=abc");
    assert_eq!(redact("plain prose with no secrets"), "plain prose with no secrets");
}

#[test]
fn is_idempotent() {
    let proj = format!("sk-proj-{}", "Zq8".repeat(15));
    let input = format!(
        "{proj}\npassword=hunter22\npostgres://u:p@h/d\nAuthorization: Bearer {}\ntoken: Option<String>\n",
        "t".repeat(30)
    );
    assert_masked(&input, &proj);
    let once = redact(&input);
    assert_eq!(redact(&once), once);
}

#[test]
fn masks_suffixed_keys_and_diff_lines() {
    let v = "Zk9mQ2x7Rt";
    for key in ["SECRET_KEY", "API_SECRET_KEY", "private_key"] {
        let out = redact(&format!("{key}={v}"));
        assert_eq!(out, format!("{key}=***"));
    }
    let out = redact(&format!(r#"client_secret_key: "{v}""#));
    assert_eq!(out, r#"client_secret_key: "***""#);
    let sk = format!("sk-{}", "a1B2".repeat(12));
    let out = redact(&format!("+OPENAI_API_KEY={sk}"));
    assert_eq!(out, "+OPENAI_API_KEY=***");
    assert_eq!(redact(&out), out);
}

#[test]
fn masks_vendor_key_shapes() {
    let stripe = format!("sk_live_{}", "51HxAbC9".repeat(4));
    assert_eq!(redact(&format!("STRIPE_KEY={stripe}")), "STRIPE_KEY=***");
    let test = format!("sk_test_{}", "4eC39HqL".repeat(3));
    assert_eq!(redact(&format!("use {test} here")), "use *** here");
    let rk = format!("rk_live_{}", "Zz09Yy18".repeat(3));
    assert_eq!(redact(&format!("rk {rk}")), "rk ***");
    let hf = format!("hf_{}", "AbCdEf12".repeat(4));
    assert_eq!(redact(&format!("token {hf} ok")), "token *** ok");
    let google = format!("AIza{}", "SyD-abc_DEF0123456789abcdefghijklm");
    assert_eq!(google.len(), 4 + 34);
    let google = format!("{google}n");
    assert_eq!(redact(&format!("key {google} end")), "key *** end");
    let npm = format!("npm_{}", "a1B2c3D4e5F6".repeat(3));
    assert_eq!(redact(&format!("//registry/:_authToken {npm}")), "//registry/:_authToken ***");
    // Code names with the same prefixes stay.
    for code in ["hf_hub_download", "sk_live_mode", "npm_config_cache", "token_count", "AIzaWrapper"] {
        assert_eq!(redact(code), code);
    }
}

#[test]
fn secret_like_hotwords() {
    use vprompt_core::redact::is_secret_like;
    for w in [
        format!("sk_live_{}", "51HxAbC9".repeat(4)),
        format!("hf_{}", "AbCdEf12".repeat(4)),
        "***".to_string(),
        "SECRET_KEY=***".to_string(),
        "django_insecure_9f8e7d6c5b4a3f2e1d0c9b8a".to_string(),
        "abc_DEF0123456789abcdefghijklmn".to_string(),
    ] {
        assert!(is_secret_like(&w), "{w}");
    }
    for w in ["token_count", "STRIPE_KEY", "SECRET_KEY", "HF_TOKEN", "parse_header_v2", "Utf8ToUtf16Converter", "main.rs"] {
        assert!(!is_secret_like(w), "{w}");
    }
}
