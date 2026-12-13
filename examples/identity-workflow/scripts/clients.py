"""Two explicitly different E1 clients: native protocol and real browser.

The protocol client validates TLS and follows the real provider forms. It does
not claim JavaScript, SameSite or browser cookie-policy enforcement. Browser
mode uses a new Playwright profile; no connected/user browser is accessed.
"""
from __future__ import annotations

import copy
from dataclasses import dataclass
from html.parser import HTMLParser
import http.cookiejar
import json
import urllib.error
import urllib.parse
import urllib.request


@dataclass
class Response:
    status: int
    headers: dict
    body: bytes

    def json(self):
        return json.loads(self.body)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, file_pointer, code, message, headers, new_url):
        return None


class LoginForm(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.action = None
        self.fields = {}
        self.inside = False

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "form" and attrs.get("id") == "kc-form-login":
            self.inside = True
            self.action = attrs.get("action")
        elif tag == "input" and self.inside and attrs.get("name"):
            self.fields[attrs["name"]] = attrs.get("value", "")

    def handle_endtag(self, tag):
        if tag == "form":
            self.inside = False


def change_query(url, name, value):
    parts = urllib.parse.urlsplit(url)
    fields = urllib.parse.parse_qs(parts.query, keep_blank_values=True)
    fields[name] = [value]
    return urllib.parse.urlunsplit(parts._replace(query=urllib.parse.urlencode(fields, doseq=True)))


def clone_cookies(source):
    # CookieJar owns an unpicklable RLock. Copy public cookie records into a
    # fresh jar instead of attempting to deepcopy the synchronized container.
    target = http.cookiejar.CookieJar()
    for cookie in source:
        target.set_cookie(copy.deepcopy(cookie))
    return target


class ProtocolActor:
    browser_verified = False

    def __init__(self, environment):
        self.environment = environment
        self.jar = http.cookiejar.CookieJar()
        self._rebuild()
        self.callback_url = None
        self.before_callback_cookies = None

    def _rebuild(self):
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect(),
            urllib.request.HTTPSHandler(context=self.environment.trust),
            urllib.request.HTTPCookieProcessor(self.jar),
        )

    def fetch(self, url, method="GET", data=None, headers=None):
        expected = {self.environment.app_origin, self.environment.provider_origin}
        parsed = urllib.parse.urlsplit(url)
        origin = urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, "", "", ""))
        if origin not in expected:
            raise AssertionError("redirect escaped the two owned HTTPS origins")
        request = urllib.request.Request(url, data=data, headers=headers or {}, method=method)
        try:
            stream = self.opener.open(request, timeout=8)
        except urllib.error.HTTPError as error:
            stream = error
        with stream:
            body = stream.read(1024 * 1024 + 1)
            if len(body) > 1024 * 1024:
                raise AssertionError("response exceeded the acceptance byte bound")
            return Response(stream.code, {k.lower(): v for k, v in stream.headers.items()}, body)

    def request(self, method, path, value=None, csrf=None, origin=True, headers=None):
        fields = dict(headers or {})
        if method not in ("GET", "HEAD", "OPTIONS") and origin is not False:
            fields["Origin"] = self.environment.app_origin if origin is True else origin
        if csrf is not None:
            fields["X-CSRF-Token"] = csrf
        data = None
        if value is not None:
            fields["Content-Type"] = "application/json"
            data = json.dumps(value).encode()
        return self.fetch(self.environment.app_origin + path, method, data, fields)

    def login(self, user, *, wrong_nonce=False, wrong_state=False, before_callback=None):
        start = self.request("GET", "/auth/login")
        assert start.status in (302, 303), "login initiation did not redirect"
        assert "no-store" in start.headers.get("cache-control", ""), "login state was cacheable"
        location = start.headers["location"]
        query = urllib.parse.parse_qs(urllib.parse.urlsplit(location).query)
        assert query.get("code_challenge_method") == ["S256"], "PKCE S256 missing"
        assert query.get("redirect_uri") == [self.environment.app_origin + "/auth/callback"]
        assert query.get("state") and query.get("nonce") and query.get("code_challenge")
        if wrong_nonce:
            location = change_query(location, "nonce", "controlled-negative-nonce")
        page = self.fetch(location)
        for _ in range(8):
            if page.status not in (302, 303):
                break
            location = urllib.parse.urljoin(location, page.headers["location"])
            page = self.fetch(location)
        assert page.status == 200, "provider login page unavailable"
        form = LoginForm()
        form.feed(page.body.decode())
        assert form.action, "actual provider login form missing"
        fields = dict(form.fields, username=user["username"],
                      password=self.environment.passwords[user["name"]])
        location = urllib.parse.urljoin(location, form.action)
        page = self.fetch(location, "POST", urllib.parse.urlencode(fields).encode(),
                          {"Content-Type": "application/x-www-form-urlencoded"})
        for _ in range(10):
            assert page.status in (302, 303), "provider did not complete real login"
            location = urllib.parse.urljoin(location, page.headers["location"])
            if location.startswith(self.environment.app_origin + "/auth/callback?"):
                self.callback_url = location
                self.before_callback_cookies = clone_cookies(self.jar)
                if before_callback:
                    before_callback()
                if wrong_state:
                    location = change_query(location, "state", "controlled-negative-state")
                callback = self.fetch(location)
                if callback.status == 303:
                    destination = urllib.parse.urljoin(location, callback.headers["location"])
                    assert destination == self.environment.app_origin + "/me", "callback destination is not fixed"
                    return self.fetch(destination)
                return callback
            page = self.fetch(location)
        raise AssertionError("provider redirect bound exceeded")

    def replay(self):
        assert self.callback_url and self.before_callback_cookies is not None, "callback replay witness was not captured"
        replay = ProtocolActor(self.environment)
        replay.jar = clone_cookies(self.before_callback_cookies)
        replay._rebuild()
        return replay.fetch(self.callback_url), replay

    def cookies(self):
        return [dict(name=cookie.name, value=cookie.value, domain=cookie.domain,
                     path=cookie.path, secure=cookie.secure,
                     httpOnly=cookie.has_nonstandard_attr("HttpOnly"),
                     sameSite=cookie.get_nonstandard_attr("SameSite"),
                     hostOnly=not cookie.domain_specified) for cookie in self.jar]

    def close(self):
        self.jar.clear()


class BrowserActor(ProtocolActor):
    browser_verified = True

    def __init__(self, environment, browser):
        self.environment = environment
        self.context = browser.new_context(ignore_https_errors=False)
        self.page = self.context.new_page()
        self.page.set_default_timeout(15000)
        self.callback_url = None
        self.before_callback_cookies = None

    def _protocol_copy(self):
        actor = ProtocolActor(self.environment)
        for cookie in self.context.cookies():
            # stdlib CookieJar canonicalizes an unqualified localhost response
            # host to localhost.local; Chromium exposes the same host as
            # localhost. This preserves the cookie's host-only scope.
            domain = "localhost.local" if cookie["domain"] == "localhost" else cookie["domain"]
            actor.jar.set_cookie(http.cookiejar.Cookie(
                0, cookie["name"], cookie["value"], None, False,
                domain, cookie["domain"].startswith("."),
                cookie["domain"].startswith("."), cookie["path"], True,
                cookie["secure"], None, True, None, None,
                {"HttpOnly": None} if cookie["httpOnly"] else {}, False,
            ))
        return actor

    def request(self, method, path, value=None, csrf=None, origin=True, headers=None):
        # Deliberate malformed Origin and forbidden-header probes are native
        # server tests. Normal app requests are browser fetch with real cookies.
        if origin is not True or headers:
            return self._protocol_copy().request(method, path, value, csrf, origin, headers)
        if not self.page.url.startswith(self.environment.app_origin + "/"):
            self.page.goto(self.environment.app_origin + "/me", wait_until="domcontentloaded")
        result = self.page.evaluate("""async input => {
          const headers = {};
          if (input.csrf !== null) headers['X-CSRF-Token'] = input.csrf;
          if (input.value !== null) headers['Content-Type'] = 'application/json';
          const response = await fetch(input.path, {method: input.method,
            credentials: 'same-origin', redirect: 'manual', headers,
            body: input.value === null ? undefined : JSON.stringify(input.value)});
          return {status: response.status, headers: Object.fromEntries(response.headers),
                  body: await response.text()};
        }""", dict(method=method, path=path, value=value, csrf=csrf))
        return Response(result["status"], result["headers"], result["body"].encode())

    def login(self, user, *, wrong_nonce=False, wrong_state=False, before_callback=None):
        # page.route handles only the first URL of a redirect chain:
        # https://playwright.dev/python/docs/api/class-page#page-route
        # CDP Fetch emits requestPaused for redirected requests too. Request
        # stage pauses before transmission; continueRequest changes only the
        # URL for the controlled negative input, never cookies or responses.
        # https://github.com/ChromeDevTools/devtools-protocol/blob/master/pdl/domains/Fetch.pdl
        provider_endpoint = self.environment.issuer + "/protocol/openid-connect/auth"
        callback_endpoint = self.environment.app_origin + "/auth/callback"
        self.callback_url = None
        self.before_callback_cookies = None
        session = self.context.new_cdp_session(self.page)
        seen, paused = set(), set()
        interception_error = None

        def endpoint(url):
            return urllib.parse.urlunsplit(urllib.parse.urlsplit(url)._replace(query="", fragment=""))

        def intercepted(event):
            nonlocal interception_error
            request_id = event["requestId"]
            paused.add(request_id)
            try:
                assert interception_error is None, "browser interception already failed"
                assert "responseStatusCode" not in event and "responseErrorReason" not in event, "browser interception was not before transmission"
                request = event["request"]
                assert event["resourceType"] == "Document" and request["method"] == "GET", "unexpected browser login request"
                url = request["url"]
                target = endpoint(url)
                assert target in (provider_endpoint, callback_endpoint), "browser login interception escaped its fixed endpoints"
                query = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query, keep_blank_values=True)
                parameters = {"requestId": request_id}
                if target == provider_endpoint:
                    assert not seen, "browser provider authorization was intercepted more than once or out of order"
                    assert query.get("code_challenge_method") == ["S256"], "browser PKCE S256 missing"
                    assert query.get("redirect_uri") == [callback_endpoint], "browser callback URI changed"
                    assert all(len(query.get(name, [])) == 1 and query[name][0]
                               for name in ("state", "nonce", "code_challenge")), "browser authorization inputs missing or ambiguous"
                    seen.add("provider")
                    if wrong_nonce:
                        parameters["url"] = change_query(url, "nonce", "controlled-negative-nonce")
                else:
                    assert seen == {"provider"}, "browser callback was intercepted more than once or before authorization"
                    assert all(len(query.get(name, [])) == 1 and query[name][0]
                               for name in ("state", "code")), "browser callback inputs missing or ambiguous"
                    self.callback_url = url
                    self.before_callback_cookies = self._protocol_copy().jar
                    assert any(cookie.name == "__Host-apikit-session" for cookie in self.before_callback_cookies), "browser callback cookie witness missing"
                    seen.add("callback")
                    if before_callback:
                        before_callback()
                    if wrong_state:
                        parameters["url"] = change_query(url, "state", "controlled-negative-state")
                session.send("Fetch.continueRequest", parameters)
                paused.remove(request_id)
            except BaseException as error:
                if interception_error is None:
                    interception_error = error
                try:
                    session.send("Fetch.failRequest", {"requestId": request_id, "errorReason": "Aborted"})
                    paused.remove(request_id)
                except Exception:
                    # Retain this paused ID for the mandatory cleanup retry.
                    pass

        def observed(expected):
            if interception_error is not None:
                raise interception_error
            assert seen == expected, "browser did not intercept the required login redirect hops"

        try:
            session.on("Fetch.requestPaused", intercepted)
            session.send("Fetch.enable", {"patterns": [
                {"urlPattern": target + "*", "requestStage": "Request", "resourceType": "Document"}
                for target in (provider_endpoint, callback_endpoint)
            ]})
            self.page.goto(self.environment.app_origin + "/auth/login", wait_until="domcontentloaded")
            observed({"provider"})
            self.page.locator("#username").fill(user["username"])
            self.page.locator("#password").fill(self.environment.passwords[user["name"]])
            with self.page.expect_response(lambda response: endpoint(response.url) == callback_endpoint) as pending:
                self.page.locator("#kc-login").click()
            observed({"provider", "callback"})
            callback = pending.value
            if callback.status == 303:
                self.page.wait_for_url(self.environment.app_origin + "/me")
                return self.request("GET", "/me")
            return Response(callback.status, callback.headers, callback.body())
        finally:
            cleanup_errors = []
            for request_id in tuple(paused):
                try:
                    session.send("Fetch.failRequest", {"requestId": request_id, "errorReason": "Aborted"})
                except Exception as error:
                    cleanup_errors.append(error)
            if cleanup_errors:
                # Disabling interception must not release a request whose
                # negative-input hook failed and whose abort was not confirmed.
                try:
                    self.page.close()
                except Exception as error:
                    cleanup_errors.append(error)
            try:
                session.send("Fetch.disable")
            except Exception as error:
                cleanup_errors.append(error)
            try:
                session.detach()
            except Exception as error:
                cleanup_errors.append(error)
            if cleanup_errors:
                raise RuntimeError("browser login interception cleanup failed") from None
            # Event-handler failures, including ones delivered while consuming
            # the response, must not become successful unmodified navigation.
            if interception_error is not None:
                raise interception_error from None

    def cookies(self):
        return [dict(cookie, hostOnly=not cookie["domain"].startswith("."))
                for cookie in self.context.cookies()]

    def close(self):
        self.context.close()
