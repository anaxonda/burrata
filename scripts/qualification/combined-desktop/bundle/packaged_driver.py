"""Bridge from the combined receipt runner to one owned packaged session."""
from pathlib import Path

from downloads_lane import bind as bind_downloads
from observe import STAGES, incomplete, load_driver

STARTUP_PROJECTOR = "12694046c2085f431f5a95c43455e5fc3850d1402d7b0915fb59b776c270f524"


class PackagedDriver:
    def __init__(self, session, projector, pins, downloads_directory=None):
        self.session = session
        self.projector = projector
        self.pins = pins
        self.downloads = bind_downloads(session, downloads_directory) if downloads_directory else None

    def start(self):
        self.session.start()

    def admitted_provenance(self):
        return self.session.admitted_provenance()

    def owns_session(self):
        return self.session.owns_session()

    def readiness(self):
        reading = self.session.readiness()
        if reading.get("refusal") != "FRONTEND_NOT_READY":
            return reading["receipt"]
        projection = "unavailable"
        if self.owns_session() is True:
            try:
                nodes, complete = self.session.owned_startup_candidates()
                # Candidate objects come from the pinned projector's reviewed ABI.
                if isinstance(nodes, (list, tuple)) and len(nodes) == 1:
                    projection = self.projector.project(
                        [self.projector.Candidate(**nodes[0])], scan_complete=complete
                    )
            except Exception:
                pass
        if self.owns_session() is not True:
            projection = "unavailable"
        first_missing = {
            "hydration-pending": "hydration",
            "hydration-preferences-refused": "hydration",
            "hydration-playback-refused": "hydration",
        }.get(projection, "rendererRoundTrip")
        stages = dict.fromkeys(STAGES, "incomplete")
        stages["rendererRoundTrip"] = "fail"
        return {"verdict": "fail", "firstMissing": first_missing, "stages": stages,
                "startupRefusal": projection}

    def observe(self, name):
        actor = self.downloads if name == "downloads" and self.downloads else self.session.route_actors.get(name)
        return actor() if actor is not None else incomplete("not-observed")

    def close(self):
        return self.session.close()


def create_driver(pin, *, session, projector_path: Path, downloads_directory: Path | None = None):
    return PackagedDriver(session, load_driver(projector_path, STARTUP_PROJECTOR), pin, downloads_directory)
