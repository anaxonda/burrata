"""Use the existing exact native, route and AX checks in one owned session."""
from observe import incomplete, load_driver

MODULES = {
    "downloads.py": "8cfbc1116f3ace7000eb00ea82c191c6720a3fa1a58e0d5fe0f3d50a646f8c98",
    "downloads-route.py": "c19988f1ec5287a44c5348f1d93d84fb19435fa2c10553b30fee260ff398fa1d",
    "downloads-status-description.py": "edd6d03e0834728a73ee1d05be38a3d02a3552cf62a04e214278c7c2067b196d",
}


def bind(session, directory):
    native, route, accessibility = (
        load_driver(directory / filename, digest) for filename, digest in MODULES.items()
    )

    def observe():
        if session.owns_session() is not True:
            return incomplete("ownership")
        client = session.read_client()
        before = native.playback(client)
        qualified = native.qualify(client)
        if qualified.get("completedAnd37PercentJobsMatched") is not True:
            return {"verdict": "fail", "reason": "assertion"}
        if session.owns_session() is not True:
            return incomplete("ownership")
        port, token = session.owned_control_endpoint()
        route.open_collection(port, token)
        result = accessibility.observe(session.owned_downloads_activity())
        expected = [(native.ALPHA, "downloading", 37), (native.ZULU, "completed", 100)]
        if (result != {"passed": True, "outcome": accessibility.SUCCESS}
                or native.jobs(client) != expected or native.playback(client) != before):
            return {"verdict": "fail", "reason": "assertion"}
        if session.owns_session() is not True:
            return incomplete("ownership")
        return {"verdict": "pass", "checks": {
            "twoExactJobs": True, "nativeValue37": True, "sameRowTitleStatus": True,
        }}
    return observe
