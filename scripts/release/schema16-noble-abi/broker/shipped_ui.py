"""Single export through the exact f58 renderer and owned native Save."""
import time

from check import require
from native_broker import NativeExportBroker

CREATE = "Back up now"
MEDIA = "Include verified audio files and adjacent lyrics sidecars"
AUTOMATIC = "Enable automatic backups"
DONE = "Backup completed and verified."
CANCELED = "Backup canceled."


class ShippedBackupView:
    def __init__(self, ui, atspi):
        self.ui, self.atspi = ui, atspi

    def observe(self):
        root = self.ui.app_root()
        state = self.atspi.StateType
        roles = self.atspi.Role
        media = self.ui.one(root, {MEDIA}, roles.CHECK_BOX)
        schedule = self.ui.one(root, {AUTOMATIC}, roles.CHECK_BOX)
        actions = self.ui.named(root, {CREATE}, roles.PUSH_BUTTON)
        require(len(actions) <= 1, "export-ui-create-ambiguous")
        labels = self.ui.labels(root)
        return {
            "automatic": schedule.get_state_set().contains(state.CHECKED),
            "media": media.get_state_set().contains(state.CHECKED),
            "createReady": len(actions) == 1 and actions[0].get_state_set().contains(state.SENSITIVE),
            "completionCount": labels.count(DONE),
            "failed": any(label == CANCELED or label.startswith("Backup did not finish:")
                          for label in labels),
        }

    def press_create(self):
        self.ui.press(self.ui.app_root(), {CREATE}, self.atspi.Role.PUSH_BUTTON)


class ShippedUIBroker(NativeExportBroker):
    def __init__(self, scope, child, actor, renderer, view, inspect_trace=None):
        trace = {} if inspect_trace is None else {"inspect_trace": inspect_trace}
        super().__init__(scope, child, actor, renderer, **trace)
        self.view = view
        self.ui_completed = False
        self.phase = "route"

    def observe_ui(self):
        self.startup.poll_owned(self.child)
        require(self.owner_probe() == self.scope, "export-ui-owner")
        result = self.view.observe()
        require(self.owner_probe() == self.scope, "export-ui-owner")
        require(result.get("automatic") is False and result.get("media") is False
                and result.get("failed") is False, "export-ui-state")
        return result

    def export_via_ui(self, output_id):
        self.navigate_backup_settings()
        self.phase = "create-readiness"
        before = self.observe_ui()
        require(before.get("createReady") is True and before.get("completionCount") == 0,
                "export-ui-create-not-ready")
        require(not self.actor.modals(), "export-ui-existing-modal")
        self.actor.mount(absent=True)

        def press_create():
            # Re-observe after approval, before the one mutation.
            ready = self.observe_ui()
            require(ready.get("createReady") is True and ready.get("completionCount") == 0,
                    "export-ui-create-not-ready")
            self.view.press_create()

        self.phase = "create-action"
        self.actor.begin_shipped_create(press_create)
        self.phase = "chooser-ownership"
        deadline = time.monotonic() + 10
        while not self.actor.modals():
            self.startup.poll_owned(self.child)
            require(time.monotonic() < deadline, "export-ui-save-dialog-timeout")
            time.sleep(0.05)
        observed = self.actor.observe_save_dialog()
        handle = observed["dialog"]
        self.phase = "path-edit"
        try:
            prepared = self.prepare_owned_save(handle, self.actor.destination)
        finally:
            self.phase = self.actor.save_phase or self.phase
        require(prepared.get("destinationAbsent") is True
                and prepared.get("outputDirectoryIdentity") == output_id, "export-ui-save-mount")
        self.phase = "save-action"
        try:
            saved = self.accept_owned_save(handle, self.actor.destination, output_id)
        finally:
            self.phase = self.actor.save_phase or self.phase
        require(saved.get("scope") == self.scope and saved.get("action") == "save"
                and saved.get("dialogClosed") is True and saved.get("overwritePrompt") is False,
                "export-ui-save-ack")

        self.phase = "ui-completion"
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            observed = self.observe_ui()
            count = observed.get("completionCount")
            require(type(count) is int and count in (0, 1), "export-ui-completion-ambiguous")
            if count == 1:
                require(observed.get("createReady") is True and not self.actor.modals(),
                        "export-ui-completion-unsettled")
                self.ui_completed = True
                return True
            time.sleep(0.1)
        raise ValueError("export-ui-completion-timeout")

    def collect(self):
        return {**super().collect(), "uiCompleted": self.ui_completed}


def compose_shipped_actor(scope, child, profile, output, **worker_bindings):
    from native_broker import compose_exact_actor

    bound = compose_exact_actor(scope, child, profile, output, **worker_bindings)
    view = ShippedBackupView(bound.actor.ui, bound.actor.atspi)
    return ShippedUIBroker(scope, child, bound.actor, bound.renderer, view)
