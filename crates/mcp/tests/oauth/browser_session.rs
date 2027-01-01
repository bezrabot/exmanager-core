use reqwest::{Client, Response};

pub(super) async fn check_admin_consent(http: &Client, issuer: &str, login: &Response) {
    let mcp_web_cookie = login
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            value
                .strip_prefix("exmanager-web=")
                .map(|_| value.split(';').next().unwrap())
        })
        .expect("an invitation spent on MCP also signs the person into the web page");
    assert_eq!(
        http.get(format!("{issuer}/account"))
            .header("Cookie", mcp_web_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
}

pub(super) fn check_app_consent(response: &Response) {
    assert!(
        response
            .headers()
            .get_all("set-cookie")
            .iter()
            .all(|value| { !value.to_str().unwrap().starts_with("exmanager-web=") })
    );
}
