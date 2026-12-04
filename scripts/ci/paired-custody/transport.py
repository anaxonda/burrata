"""Held Linux/GitHub adapters. Only the separately routed entry point uses them."""
from contextlib import contextmanager
import json
import signal
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener



REPO = "anaxonda/burrata"
API = f"https://api.github.com/repos/{REPO}/actions/artifacts"
ARTIFACT_IDS = frozenset({15777679868, 15799365121, 15797821364, 15795051658})


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


@contextmanager
def operation_deadline(budget, *, maximum=15):
    """Interrupt blocking transport operations while preserving teardown reserve."""
    seconds = min(budget(), maximum)
    if seconds <= 0 or signal.getitimer(signal.ITIMER_REAL) != (0.0, 0.0):
        raise TimeoutError("transport deadline unavailable")

    def expired(_signum, _frame):
        raise TimeoutError("transport operation exceeded budget")

    prior = signal.signal(signal.SIGALRM, expired)
    try:
        signal.setitimer(signal.ITIMER_REAL, seconds)
        yield seconds
        budget()
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, prior)


class Actions:
    def __init__(self, token, budget, opener=None):
        if not token or any(char.isspace() for char in token):
            raise ValueError("missing Actions read credential")
        self.token, self.budget = token, budget
        self.opener = opener or build_opener(ProxyHandler({}), NoRedirect())

    def request(self, url, *, authenticated):
        parsed = urlsplit(url)
        if authenticated and (parsed.scheme, parsed.netloc) != ("https", "api.github.com"):
            raise ValueError("authenticated request outside Actions origin")
        headers = {"Accept": "application/vnd.github+json"}
        if authenticated:
            headers["Authorization"] = f"Bearer {self.token}"
        response = None
        try:
            with operation_deadline(self.budget) as timeout:
                response = self.opener.open(Request(url, headers=headers), timeout=timeout)
            return response
        except BaseException:
            if response is not None:
                response.close()
            raise

    def endpoint(self, artifact):
        if type(artifact) is not int or artifact not in ARTIFACT_IDS:
            raise ValueError("artifact outside exact input set")
        return f"{API}/{artifact}"

    def metadata(self, artifact):
        return self.json(self.endpoint(artifact))

    def json(self, url, *, limit=16_384):
        with self.request(url, authenticated=True) as response:
            with operation_deadline(self.budget):
                data = response.read(limit + 1)
        if len(data) > limit:
            raise ValueError("artifact metadata too large")
        return json.loads(data)

    @contextmanager
    def stream(self, artifact):
        try:
            response = self.request(self.endpoint(artifact) + "/zip", authenticated=True)
        except HTTPError as error:
            with error:
                if error.code != 302:
                    raise
                target = error.headers.get("Location", "")
            parsed = urlsplit(target)
            hostname = parsed.hostname or ""
            if (parsed.scheme != "https" or parsed.username or parsed.password or parsed.port not in (None, 443)
                    or not hostname.endswith((".blob.core.windows.net", ".actions.githubusercontent.com"))):
                raise ValueError("unexpected artifact redirect")
            response = self.request(target, authenticated=False)
        with response:
            yield BudgetedReader(response, self.budget)


class BudgetedReader:
    def __init__(self, stream, budget):
        self.stream, self.budget = stream, budget

    def read(self, count):
        with operation_deadline(self.budget):
            return self.stream.read1(count)
