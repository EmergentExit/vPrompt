//! Proxy routing, in its own test process because it sets proxy variables.
//! The proxy points at a closed port, so anything sent through it fails.

use vprompt_core::client::client_builder;

fn dead_proxy() {
    // SAFETY: the only test in this binary; set before any client exists.
    unsafe {
        for k in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::set_var(k, "http://127.0.0.1:9");
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
    }
}

#[tokio::test]
async fn local_servers_are_reached_past_the_proxy() {
    dead_proxy();
    let mut srv = mockito::Server::new_async().await;
    let _m = srv.mock("GET", "/v1/models").with_body("{}").expect_at_least(1).create_async().await;
    let url = format!("{}/v1/models", srv.url());

    // A default client follows the proxy (and fails): the setup is in effect.
    let plain = reqwest::Client::new().get(&url).send().await;
    assert!(plain.is_err() || !plain.unwrap().status().is_success(), "the dead proxy should block a default client");

    let r = client_builder(&url).build().unwrap().get(&url).send().await.unwrap();
    assert!(r.status().is_success());
}
