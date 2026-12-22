use rose_game_common::messages::server::ServerMessage;
use tokio::sync::mpsc::{self, UnboundedReceiver};

use super::super::{Action as MallAction, MallUiState};
use super::*;

const SAMPLE_TOKEN: &str = "a b+c&d=e?#/%é";

fn endpoint() -> Endpoint {
    Endpoint::parse("https://pay.example.test/donate?lang=fr&note=x%26y#steps").unwrap()
}

fn token_reply(token: Option<&str>) -> ServerMessage {
    ServerMessage::MallDonationToken {
        token: token.map(str::to_owned),
    }
}

fn mall_list(mall_points: i64) -> ServerMessage {
    ServerMessage::MallList {
        catalog: Vec::new(),
        storage: Vec::new(),
        mall_points,
    }
}

fn no_browser(_: &str) -> bool {
    panic!("checkout should not have launched")
}

fn expect_token_request(outgoing: &mut UnboundedReceiver<ClientMessage>) {
    assert!(matches!(
        outgoing.try_recv(),
        Ok(ClientMessage::MallDonationTokenRequest)
    ));
    assert!(outgoing.try_recv().is_err());
}

#[test]
fn requires_an_absolute_https_endpoint_without_credentials_or_existing_token() {
    assert!(Endpoint::configured(None).is_err());
    for value in [
        "",
        "/donate",
        "http://pay.example.test/donate",
        "ftp://pay.example.test/donate",
        "https:/pay.example.test/donate",
        "https:///pay.example.test/donate",
        "https://?lang=fr",
        "https://user:pass@pay.example.test/donate",
        "https://user@pay.example.test/donate",
        "https://@pay.example.test/donate",
        "https://pay.example.test/donate?%74oken=placeholder",
        "https://pay.example.test/donate?token=",
    ] {
        assert!(Endpoint::parse(value).is_none(), "accepted {value}");
    }
}

#[test]
fn puts_one_encoded_token_in_the_query_without_changing_other_fields() {
    let url = endpoint().handoff_url(SAMPLE_TOKEN);
    assert_eq!(
        url.as_str(),
        "https://pay.example.test/donate?lang=fr&note=x%26y&token=a+b%2Bc%26d%3De%3F%23%2F%25%C3%A9#steps"
    );
    assert_eq!(
        url.query_pairs().filter(|(key, _)| key == "token").count(),
        1
    );
    assert!(url
        .query_pairs()
        .any(|(key, value)| key == "token" && value == SAMPLE_TOKEN));
}

#[test]
fn requires_both_clicks_and_refreshes_only_on_request() {
    let (requests, mut outgoing) = mpsc::unbounded_channel();
    let mut mall = MallUiState::default();
    mall.set_connection(Some(&requests));
    let endpoint = endpoint();
    let now = Instant::now();
    let click = |mall: &mut MallUiState, action| {
        mall.act_checkout(&requests, action, Some(&endpoint), now, no_browser);
    };
    mall.act_checkout(&requests, Action::Request, None, now, no_browser);
    mall.receive(&token_reply(Some("unsolicited")), None);
    click(&mut mall, Action::Open);
    assert!(outgoing.try_recv().is_err());

    mall.act(&requests, MallAction::Refresh);
    click(&mut mall, Action::Request);
    assert!(matches!(
        outgoing.try_recv(),
        Ok(ClientMessage::MallListRequest)
    ));
    assert!(outgoing.try_recv().is_err());
    mall.receive(&mall_list(5), None);

    click(&mut mall, Action::Request);
    click(&mut mall, Action::Request);
    click(&mut mall, Action::Open);
    mall.act(&requests, MallAction::Refresh);
    expect_token_request(&mut outgoing);
    mall.receive(&token_reply(Some(SAMPLE_TOKEN)), None);
    mall.receive(&token_reply(Some("unsolicited duplicate")), None);
    click(&mut mall, Action::Request);
    assert!(outgoing.try_recv().is_err());

    let mut launched = false;
    mall.act_checkout(&requests, Action::Open, Some(&endpoint), now, |url| {
        let url = Url::parse(url).unwrap();
        assert!(url
            .query_pairs()
            .any(|(key, value)| key == "token" && value == SAMPLE_TOKEN));
        launched = true;
        true
    });
    assert!(launched);
    click(&mut mall, Action::Open);
    assert!(outgoing.try_recv().is_err());
    assert!(!mall.refresh_on_idle);
    assert_eq!(mall.snapshot.as_ref().unwrap().points, 5);
    mall.act(&requests, MallAction::Refresh);
    assert!(matches!(
        outgoing.try_recv(),
        Ok(ClientMessage::MallListRequest)
    ));
    mall.receive(&mall_list(12), None);
    assert_eq!(mall.snapshot.as_ref().unwrap().points, 12);
}

#[test]
fn canceled_or_timed_out_requests_must_drain_before_another_request() {
    for timeout in [false, true] {
        let (requests, mut outgoing) = mpsc::unbounded_channel();
        let mut mall = MallUiState::default();
        mall.set_connection(Some(&requests));
        let endpoint = endpoint();
        let now = Instant::now();
        let click = |mall: &mut MallUiState, action| {
            mall.act_checkout(&requests, action, Some(&endpoint), now, no_browser);
        };
        click(&mut mall, Action::Request);
        expect_token_request(&mut outgoing);
        if timeout {
            assert_eq!(
                mall.checkout.update(Some(&endpoint), now + HANDOFF_WINDOW),
                Some(TIMED_OUT)
            );
        } else {
            click(&mut mall, Action::Cancel);
        }
        click(&mut mall, Action::Request);
        click(&mut mall, Action::Open);
        assert!(outgoing.try_recv().is_err());
        mall.act(&requests, MallAction::Refresh);
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::MallListRequest)
        ));
        mall.receive(&token_reply(Some("stale")), None);
        mall.receive(&mall_list(5), None);
        click(&mut mall, Action::Open);
        assert!(outgoing.try_recv().is_err());
        click(&mut mall, Action::Request);
        expect_token_request(&mut outgoing);
    }
}

#[test]
fn discards_ready_tokens_on_close_expiry_or_destination_change() {
    let (requests, mut outgoing) = mpsc::unbounded_channel();
    let mut checkout = Checkout::default();
    let endpoint = endpoint();
    let other = Endpoint::parse("https://other.example.test/donate").unwrap();
    let now = Instant::now();
    for invalidation in ["close", "expiry", "destination"] {
        checkout.request(&requests, &endpoint, now);
        expect_token_request(&mut outgoing);
        checkout.receive(Some(SAMPLE_TOKEN), now);
        match invalidation {
            "close" => {
                checkout.cancel();
                assert!(checkout.open(&endpoint, now, no_browser).is_none());
            }
            "expiry" => {
                assert_eq!(
                    checkout.open(&endpoint, now + HANDOFF_WINDOW, no_browser),
                    Some(TIMED_OUT)
                );
            }
            _ => {
                assert!(checkout.open(&other, now, no_browser).is_some());
            }
        }
        assert!(checkout.open(&endpoint, now, no_browser).is_none());
        assert!(outgoing.try_recv().is_err());
    }
}

#[test]
fn replacement_connection_drops_intent_and_denial_or_launch_failure_does_not_retry() {
    let (old, mut old_outgoing) = mpsc::unbounded_channel();
    let (requests, mut outgoing) = mpsc::unbounded_channel();
    let mut mall = MallUiState::default();
    let endpoint = endpoint();
    let now = Instant::now();
    mall.set_connection(Some(&old));
    mall.act_checkout(&old, Action::Request, Some(&endpoint), now, no_browser);
    expect_token_request(&mut old_outgoing);
    assert!(mall.set_connection(Some(&requests)));
    let click = |mall: &mut MallUiState, action| {
        mall.act_checkout(&requests, action, Some(&endpoint), now, no_browser);
    };
    mall.receive(&token_reply(Some("old session")), None);
    click(&mut mall, Action::Open);
    assert!(outgoing.try_recv().is_err());

    click(&mut mall, Action::Request);
    expect_token_request(&mut outgoing);
    mall.receive(&token_reply(None), None);
    assert!(mall.notice.unwrap().contains("not available"));
    click(&mut mall, Action::Open);
    assert!(outgoing.try_recv().is_err());

    click(&mut mall, Action::Request);
    expect_token_request(&mut outgoing);
    mall.receive(&token_reply(Some(SAMPLE_TOKEN)), None);
    mall.act_checkout(&requests, Action::Open, Some(&endpoint), now, |_| false);
    assert!(mall.notice.unwrap().contains("Could not open checkout"));
    click(&mut mall, Action::Open);
    assert!(outgoing.try_recv().is_err());
}
