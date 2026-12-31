#!/usr/bin/env python3
"""Exercise a running server with a disposable person, using Playwright/Chromium.

Pass the issuer and invented person ID; read an invitation from stdin. Run the
remaining command to revoke that person. The caller provisions and cleans up the
test vault (and can use the installed deploy/exmanager.sh revoke command).
"""
import base64
import hashlib
import os
import subprocess
import sys
from urllib.parse import parse_qs, urlencode, urlsplit

from playwright.sync_api import sync_playwright


def main():
    issuer, person, *revoke = sys.argv[1:]
    assert revoke, "supply the revoke command"
    invitation = sys.stdin.readline().strip()
    assert invitation.startswith(issuer + "/signin#")
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.getenv("CHROMIUM"))
        context = browser.new_context()
        page = context.new_page()
        page.set_default_timeout(10000)
        cdp = context.new_cdp_session(page)
        cdp.send("WebAuthn.enable")
        cdp.send("WebAuthn.addVirtualAuthenticator", {"options": {
            "protocol": "ctap2", "transport": "internal", "hasResidentKey": True,
            "hasUserVerification": True, "isUserVerified": True,
            "automaticPresenceSimulation": True,
        }})
        page.goto(invitation)
        page.locator('button[formaction="/page/sign-in"]').click()
        page.wait_for_url(issuer + "/")
        page.locator('a[href="/?tab=settings"]').click()
        page.locator('a[href="/account"]').click()
        with page.expect_response("**/account/passkey/enroll/finish") as enrollment:
            page.locator("#add-passkey").click()
        assert enrollment.value.ok, enrollment.value.status
        print("Virtual passkey registered")
        password = "invented passphrase for this trial"
        page.locator('#set-password input[name="password"]').fill(password)
        with page.expect_response("**/account/password/set") as saved:
            page.locator('#set-password button[type="submit"]').click()
        assert saved.value.ok, saved.value.status

        def password_attempt(candidate):
            return context.request.post(issuer + "/account/password/login", data={
                "person": person, "password": candidate,
            }, headers={"Origin": issuer})

        context.clear_cookies()
        assert password_attempt(password).status == 204
        page.goto(issuer + "/")
        page.locator('a[href="/?tab=settings"]').wait_for()
        for _ in range(4):
            assert password_attempt("invented incorrect passphrase").status == 401
        assert password_attempt(password).status == 429
        print("Optional password works and repeated attempts are rate limited")

        context.clear_cookies()
        page.goto(issuer + "/")
        page.locator('#credential-login input[name="person"]').fill(person)
        with page.expect_response("**/account/passkey/login/finish") as login:
            page.locator("#use-passkey").click()
        assert login.value.ok, login.value.status
        page.locator('a[href="/?tab=settings"]').wait_for()
        print("Web page signed in without an invitation")

        callback = "https://invented-client.test/callback"
        public_client = context.request.post(issuer + "/register", data={
            "client_name": "Invented passkey client", "redirect_uris": [callback],
            "token_endpoint_auth_method": "none",
        })
        assert public_client.ok, public_client.status
        client_id = public_client.json()["client_id"]
        verifier = "invented-PKCE-verifier." + "a" * 24
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
        authorize = issuer + "/authorize?" + urlencode({
            "client_id": client_id, "redirect_uri": callback, "response_type": "code",
            "code_challenge": challenge.decode().rstrip("="), "code_challenge_method": "S256",
            "state": "invented-state",
        })
        page.route(callback + "**", lambda route: route.fulfill(status=200, body="Invented client"))
        context.clear_cookies()
        page.goto(authorize)
        page.locator('#credential-login input[name="person"]').fill(person)
        with page.expect_response("**/account/passkey/login/finish") as login:
            page.locator("#use-passkey").click()
        assert login.value.ok, login.value.status
        page.locator('button[name="use_session"]').click()
        page.wait_for_url(callback + "**")
        query = parse_qs(urlsplit(page.url).query)
        assert query["state"] == ["invented-state"]
        tokens = context.request.post(issuer + "/token", form={
            "grant_type": "authorization_code", "client_id": client_id, "redirect_uri": callback,
            "code": query["code"][0], "code_verifier": verifier,
        })
        assert tokens.ok, tokens.status
        access = tokens.json()["access_token"]
        print("MCP client authorized and exchanged its code without an invitation")

        subprocess.run(revoke, check=True, stdout=subprocess.DEVNULL)
        page.goto(issuer + "/")
        page.locator("#use-passkey").wait_for()
        for url in [issuer + "/", authorize]:
            page.goto(url)
            page.locator('#credential-login input[name="person"]').fill(person)
            with page.expect_response("**/account/passkey/login/start") as denied:
                page.locator("#use-passkey").click()
            assert denied.value.status == 401, denied.value.status
        denied = context.request.get(issuer + "/mcp", headers={"Authorization": "Bearer " + access})
        assert denied.status == 401, denied.status
        assert password_attempt(password).status == 401
        print("Revocation refused both sign-ins and the existing MCP token")


if __name__ == "__main__":
    main()
