use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};

use super::example::{ID, KEY, KEY_ID, Q, SIGNATURE};
use super::*;

fn asks(text: &str, keys: Value) -> Value {
    json!({
        "method": "elicitation/create",
        "params": {"message": "m", "_meta": {QUESTION: BASE64.encode(text), KEYS: keys}},
    })
}

fn read(asks: &Value) -> Result<Question, String> {
    question(asks, "hand", |_| true)
}

/// A key of its own, and what it signs for the answer `number` to `question`.
fn signed_by_another(question: &Question, number: u8) -> (String, String, String) {
    let random = SystemRandom::new();
    let how = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let key = EcdsaKeyPair::generate_pkcs8(how, &random).unwrap();
    let key = EcdsaKeyPair::from_pkcs8(how, key.as_ref(), &random).unwrap();
    let said = [SIGNS_FOR, &question.hash, &[number]].concat();
    let point = key.public_key().as_ref();
    (
        BASE64.encode(point),
        BASE64.encode(Sha256::digest(point)),
        BASE64.encode(key.sign(&random, &said).unwrap()),
    )
}

#[test]
fn given_the_contracts_example_should_take_its_signature_and_no_other() {
    let it = read(&asks(Q, json!([KEY_ID]))).unwrap();
    assert_eq!(it.id, ID);
    let yes = it.yes("once", KEY, SIGNATURE).unwrap();
    assert_eq!((&*yes.key, &*yes.signature), (KEY_ID, SIGNATURE));
    // Each letter of the signature is another once.
    for at in 0..SIGNATURE.len() {
        let mut other = SIGNATURE.to_owned();
        let letter = if &other[at..=at] == "A" { "B" } else { "A" };
        other.replace_range(at..=at, letter);
        assert_eq!(it.yes("once", KEY, &other), None, "{at}");
    }
    assert_eq!(it.yes("job", KEY, SIGNATURE), None);
    assert_eq!(it.yes("always", KEY, SIGNATURE), None);
    assert_eq!(it.yes("once", KEY_ID, SIGNATURE), None);
    assert_eq!(it.yes("once", "", ""), None);
    // One byte of the question, or another phone.
    let other = read(&asks(&Q.replace("Office PC", "Office PD"), json!([KEY_ID]))).unwrap();
    assert_eq!(other.yes("once", KEY, SIGNATURE), None);
    let elsewhere = BASE64.encode([1; 32]);
    let other = read(&asks(Q, json!([elsewhere]))).unwrap();
    assert_eq!(other.yes("once", KEY, SIGNATURE), None);
}

/// The iPhone app's own code made it (`apps/shared/Signing/SigningTests.swift`), and thirdhand's
/// tests check it too.
#[test]
fn given_the_phones_answer_to_the_example_should_take_it() {
    let text = include_str!("../../../../docs/reference/fixtures/signed-answer/answer.json");
    let phones: Value = serde_json::from_str(text).unwrap();
    let said = |name: &str| phones[name].as_str().unwrap();
    assert_eq!(said("question"), BASE64.encode(Q));
    let it = read(&asks(Q, json!([said("key_id")]))).unwrap();
    let yes = it.yes("once", said("key"), said("signature")).unwrap();
    assert_eq!(yes.key, said("key_id"));
    assert_eq!(it.yes("job", said("key"), said("signature")), None);
}

#[test]
fn given_a_right_signature_should_still_take_only_a_known_phone_and_what_is_offered() {
    let once = Q.replace(r#"["once","job"]"#, r#"["once"]"#);
    let it = read(&asks(&once, json!([KEY_ID]))).unwrap();
    let (key, id, signature) = signed_by_another(&it, 1);
    assert_eq!(it.yes("once", &key, &signature), None, "a stranger");
    let theirs = |text: &str| read(&asks(text, json!([KEY_ID, id]))).unwrap();
    assert!(theirs(&once).yes("once", &key, &signature).is_some());
    let mut job = theirs(&once);
    let random = SystemRandom::new();
    let how = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let pair = EcdsaKeyPair::generate_pkcs8(how, &random).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(how, pair.as_ref(), &random).unwrap();
    let point = pair.public_key().as_ref();
    job.keys = vec![BASE64.encode(Sha256::digest(point))];
    let said = [SIGNS_FOR, &job.hash, &[2]].concat();
    let signature = BASE64.encode(pair.sign(&random, &said).unwrap());
    let point = BASE64.encode(point);
    assert_eq!(job.yes("job", &point, &signature), None, "isn't offered");
    job.offers.push("job".into());
    assert!(job.yes("job", &point, &signature).is_some());
}

#[test]
fn given_a_question_that_cant_go_out_whole_should_say_why() {
    let longest = |size: usize| {
        let around = Q.len() - "Office PC".len();
        Q.replace("Office PC", &"a".repeat(size - around))
    };
    let whole = read(&asks(&longest(LONGEST), json!([KEY_ID]))).unwrap();
    assert_eq!(BASE64.decode(&whole.text).unwrap().len(), LONGEST);
    let wrong = |asks: Value, why: &str| {
        let said = read(&asks).unwrap_err();
        assert!(said.contains(why), "{said}");
    };
    wrong(asks(&longest(LONGEST + 1), json!([KEY_ID])), "too long");
    wrong(asks("no JSON", json!([KEY_ID])), "JSON");
    wrong(asks(r#"{"id":"x"}"#, json!([KEY_ID])), "offers");
    wrong(asks(r#"{"id":"","offers":[]}"#, json!([KEY_ID])), "empty");
    for keys in [
        json!(null),
        json!([]),
        json!(["short"]),
        json!([1]),
        json!(vec![KEY_ID; 17]),
    ] {
        wrong(asks(Q, keys), KEYS);
    }
    let mut padded = asks(Q, json!([KEY_ID]));
    let text = &mut padded["params"]["_meta"][QUESTION];
    *text = format!("{}=", text.as_str().unwrap()).into();
    wrong(padded, "base64url");
    let mut url = asks(Q, json!([KEY_ID]));
    url["method"] = "sampling/createMessage".into();
    wrong(url, "elicitation");
}

#[test]
fn given_a_saved_value_in_it_should_send_nothing() {
    for (value, text) in [
        ("hunter2", Q.replace("Notes", "hunter2")),
        // As a person reads it, and not as it is written.
        ("hun\"ter", Q.replace("Notes", r#"hun\"ter"#)),
        ("hunter2", Q.replace("Notes", r"hunter\u0032")),
    ] {
        let said = question(&asks(&text, json!([KEY_ID])), "hand", |it| {
            !it.contains(value)
        });
        assert!(said.unwrap_err().contains("saved values"), "{text}");
    }
}

#[tokio::test]
async fn given_word_that_it_is_over_should_hear_it_also_when_it_came_first() {
    let over = Over::default();
    over.note(Some(&json!({"id": "a", "how": "locked"})));
    over.note(Some(&json!({"id": "b"})));
    over.note(None);
    assert_eq!(over.of("a").await, How::Locked);
    let later = async {
        tokio::task::yield_now().await;
        over.note(Some(&json!({"id": "c", "how": "phone"})));
        over.note(Some(&json!({"id": "b", "how": "window"})));
    };
    let (how, ()) = tokio::join!(over.of("b"), later);
    assert_eq!(how, How::Window);
}
