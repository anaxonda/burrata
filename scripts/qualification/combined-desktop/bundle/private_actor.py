"""The observer's owned AT-SPI actions and refusal-only projection input."""


from pathlib import Path


class PrivateActor:
    def __init__(self, panel, renderer, projector, members):
        self.panel = panel
        self.renderer = renderer
        self.projector = projector
        # The reviewed owner module resolves every renderer peer against this digest.
        panel["WEBKIT_PIN"] = members[panel["WEBKIT"]]

    def open_document(self, pid):
        return self.renderer["DownloadActor"](pid, self.panel)

    def open_downloads(self, pid):
        actor = self.open_document(pid)
        actor.activate("Open download activity")
        actor.activate("View all downloads")

        def available():
            region = actor.region(True)
            if region is None:
                return False
            actor.owned(region)
            return len(actor.job_rows(region)) == 2

        if not actor.owner["wait"](available, seconds=5):
            raise TimeoutError("Owned Downloads activity")
        return actor

    def open_track_info_panel(self, pid):
        root = self.renderer["DownloadActor"](pid, self.panel)
        return self.panel["Actor"](pid, Path("/pkg/usr/bin/burrata"), root.connection)

    def startup_candidates(self, pid):
        # Use the same independently bound document/peer as DownloadActor.
        actor = self.renderer["DownloadActor"](pid, self.panel)
        result = []
        for node in self.panel["walk"](actor.root):
            text = node.get_name()
            if text not in self.projector.MESSAGES:
                continue
            actor.owned(node)
            result.append({"owned": True, "showing": self.panel["showing"](node),
                           "role": node.get_role_name(), "text": text})
            if len(result) > 1:
                return [], False
        return result, True
