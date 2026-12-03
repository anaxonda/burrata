"""Held read-only Noble ABI probe. No downloads, launch, app or service control."""
import ctypes
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import sysconfig

PYTHON = Path("/usr/bin/python3.12")
DIST = Path("/usr/lib/python3/dist-packages")
LIB = Path("/usr/lib/x86_64-linux-gnu")
TOOL_PATHS = {
    "systemctl": Path("/usr/bin/systemctl"),
    "dpkg-query": Path("/usr/bin/dpkg-query"),
    "Xwayland": Path("/usr/bin/Xwayland"),
    "xauth": Path("/usr/bin/xauth"),
    "xprop": Path("/usr/bin/xprop"),
    "xdotool": Path("/usr/bin/xdotool"),
    "dbus-daemon": Path("/usr/bin/dbus-daemon"),
    "weston": Path("/usr/bin/weston"),
    "bwrap": Path("/usr/bin/bwrap"),
}
LIBRARIES = {"XRes":(LIB/"libXRes.so.1", ("XResQueryVersion","XResQueryClientIds","XResGetClientPid","XResClientIdsDestroy")),
             "Xau":(LIB/"libXau.so.6", ("XauReadAuth",))}
PACKAGE_NAMES = ("python3.12-minimal","python3-gi","gir1.2-atspi-2.0","at-spi2-core",
                 "xwayland","libxres1","xauth","libxau6","x11-utils","xdotool",
                 "dbus-daemon","weston","bubblewrap","systemd")
BROKER_PINS = {
    "check.py": "6b266188844752c756622a319a03adc11d26ad06a761d4a91511e7db74bd2494",
    "codex3-schema17-private-reader-adapter-20261202.py":
        "6466d79e6c0e4e51b57886db8570072ce749d007340ab691dd3168f198d9d79a",
    "export_capsule.py": "ea1c0e8b2a1cc0cd798db362f3e721d846a9369a9ed70096db8b2ebcd5bd7f8c",
    "native_broker.py": "e9765b88ad137628560c4a57f309a86d4f4ce4c594295d199d74a58ed6ffa05b",
    "native_save_actor.py": "8a22e14a91133b9309d8cc84216669511a64afaf7f885703c5699467580e970d",
    "shipped_ui.py": "7d257d898ea5fca12befcd54099eaf471bb1957f28afb184a0c03a74c093b747",
}
ATSPI_MEMBERS = {
    "Accessible": ("get_process_id","get_text_iface","get_editable_text_iface",
                   "get_component_iface","get_state_set"),
    "Text": ("get_character_count","get_text"),
    "EditableText": ("set_text_contents",),
    "Component": ("get_extents",),
    "StateSet": ("contains",),
    "Action": ("do_action",),
}
ATSPI_ENUMS = {
    "CoordType": ("SCREEN",),
    "StateType": ("ACTIVE","CHECKED","SENSITIVE"),
    "Role": ("DIALOG","FILE_CHOOSER"),
}
COLLECTED = {"LoadState":"not-found","ActiveState":"inactive","MainPID":"0"}
BRANCH = "refs/heads/codex3-schema16-hosted-abi"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def dispatch_identity(env, expected_sha):
    require(re.fullmatch("[0-9a-f]{40}",expected_sha) is not None
            and env.get("GITHUB_ACTIONS")=="true"
            and env.get("GITHUB_EVENT_NAME")=="workflow_dispatch"
            and env.get("GITHUB_REF")==BRANCH
            and env.get("GITHUB_RUN_ATTEMPT")=="1"
            and env.get("GITHUB_SHA")==env.get("GITHUB_WORKFLOW_SHA")==expected_sha,
            "exact-abi-dispatch")
    require(env.get("RUNNER_OS")=="Linux" and env.get("RUNNER_ARCH")=="X64"
            and env.get("ImageOS")=="ubuntu24"
            and re.fullmatch("[0-9.]{5,40}",env.get("ImageVersion","")) is not None,
            "noble-runner-image")
    return env["ImageVersion"]


def hashed_file(path):
    require(path.is_file(), "abi-file-missing")
    with path.open("rb") as stream:
        return {"path":str(path),"sha256":hashlib.file_digest(stream,"sha256").hexdigest()}


def require_symbols(module, expected):
    for typename, names in expected.items():
        owner = getattr(module,typename,None)
        require(owner is not None and all(callable(getattr(owner,name,None)) for name in names),
                "abi-symbol-missing")


def require_enums(module, expected):
    for typename, names in expected.items():
        owner = getattr(module,typename,None)
        require(owner is not None and all(hasattr(owner,name) for name in names),
                "abi-enum-missing")


def dpkg_query(*args):
    return subprocess.check_output(["/usr/bin/dpkg-query",*args], timeout=5, text=True,
                                   env={"LANG":"C.UTF-8","PATH":"/usr/bin:/bin"})


def distro_abi(os_release, python, soabi):
    release = dict(line.split("=",1) for line in os_release.splitlines()
                   if "=" in line and not line.startswith("#"))
    require(release["ID"].strip('"')=="ubuntu" and release["VERSION_ID"].strip('"')=="24.04",
            "noble-distro")
    require(python==PYTHON and soabi=="cpython-312-x86_64-linux-gnu"
            and callable(getattr(hashlib,"file_digest",None)), "python312-system-abi")


def measure(env, expected_sha):
    """Future approved host runs under /usr/bin/python3.12 -I -B with no app paths."""
    image = dispatch_identity(env,expected_sha)
    distro_abi(Path("/etc/os-release").read_text(),Path(sys.executable),sysconfig.get_config_var("SOABI"))
    require(sys.flags.isolated and sys.flags.dont_write_bytecode, "isolated-import-mode")
    import gi
    import gi._gi
    gi_module = Path(gi._gi.__file__).resolve(strict=True)
    require(gi_module.is_relative_to(DIST) and "cpython-312-x86_64-linux-gnu" in gi_module.name,
            "distro-gi-abi")
    gi.require_version("Atspi","2.0")
    from gi.repository import Atspi, Gio
    require_symbols(Atspi,ATSPI_MEMBERS)
    require_enums(Atspi,ATSPI_ENUMS)
    require_symbols(Gio, {"DBusConnection": ("new_for_address_sync",)})
    typelib = LIB / "girepository-1.0/Atspi-2.0.typelib"
    registry = [Path(row) for row in dpkg_query("-L","at-spi2-core").splitlines()
                if row.endswith("/at-spi2-registryd")]
    require(len(registry)==1 and registry[0].is_relative_to("/usr"), "atspi-registry-path")
    libraries = {}
    for label,(path,symbols) in LIBRARIES.items():
        loaded = ctypes.CDLL(str(path))
        require(all(callable(getattr(loaded,name,None)) for name in symbols),"x11-symbol")
        libraries[label] = hashed_file(path.resolve(strict=True))
    packages = {}
    for name in PACKAGE_NAMES:
        value = dpkg_query("-W","-f=${Version}",name).strip()
        require(0<len(value)<=100 and "\n" not in value,"package-version")
        packages[name] = value
    return {"runnerImage":image,"python":hashed_file(PYTHON),"pythonVersion":sys.version.split()[0],
            "soabi":sysconfig.get_config_var("SOABI"),"gi":hashed_file(gi_module),
            "atspiTypelib":hashed_file(typelib),"atspiRegistry":hashed_file(registry[0]),
            "libraries":libraries,"packages":packages,
            "tools":{name:hashed_file(path) for name,path in TOOL_PATHS.items()}}


def verify_broker_imports(code_root):
    """Caller imports the exact pinned closure in a dedicated isolated interpreter.
    
    Import is capability-only. No actor, reader scope or service function is called.
    """
    require(code_root.resolve(strict=True)==code_root,"broker-code-root")
    for name,pin in BROKER_PINS.items():
        file = code_root/name
        require(file.resolve(strict=True)==file and hashed_file(file)["sha256"]==pin,"broker-code-pin")
        compile(file.read_bytes(),str(file),"exec")
    import importlib
    require(all(name not in sys.modules for name in
                ("check","export_capsule","native_save_actor","native_broker","shipped_ui")),
            "broker-import-isolation")
    # This process is dedicated to the no-app preflight. Forbid subprocesses,
    # socket creation, and exec while importing the reviewed code.
    def deny_runtime(event,_args):
        if event.startswith(("subprocess.","os.exec","os.spawn","os.posix_spawn","socket.")):
            raise RuntimeError("no-runtime-preflight")
    sys.addaudithook(deny_runtime)
    sys.path.insert(0,str(code_root))
    try:
        broker = importlib.import_module("native_broker")
        imported = importlib.import_module("shipped_ui")
        for name in ("check","export_capsule","native_save_actor","native_broker","shipped_ui"):
            require(Path(sys.modules[name].__file__).resolve(strict=True)==code_root/(name+".py"),
                    "broker-import-origin")
        broker.READER = code_root/"codex3-schema17-private-reader-adapter-20261202.py"
        reader = broker.qualified_reader()
        require(callable(broker.start_private_writer)
                and callable(imported.compose_shipped_actor)
                and all(callable(reader.get(name)) for name in ("verify_payload","run_child")),
                "broker-import-symbols")
    finally:
        sys.path.remove(str(code_root))
    return {"files":BROKER_PINS,"appInvoked":False,"servicesInvoked":False}


def collection_control(owner, worker, samples, budget_ms):
    """Offline receipt control. False means retain all backing scratch."""
    require(0 < budget_ms <= 15000 and 0<len(samples)<=20,"monitor-budget")
    nonce,pid,ticks = owner["nonce"],owner["pid"],owner["startTicks"]
    require(re.fullmatch("[0-9a-f]{32}",nonce) is not None
            and owner["unit"]==f"burrata-private-export-{nonce}.service"
            and type(pid) is int and pid>1 and type(ticks) is int and ticks>0,"monitor-owner")
    require(worker=={"unit":owner["unit"],"nonce":nonce,"entered":True,"ended":True},
            "monitor-worker-binding")
    previous = -1
    for sample in samples:
        elapsed = sample["elapsedMs"]
        require(type(elapsed) is int and previous<elapsed<=budget_ms,"monitor-elapsed")
        previous=elapsed
        require((sample["unit"],sample["pid"],sample["startTicks"])==(owner["unit"],pid,ticks),
                "monitor-sample-owner")
    terminal = samples[-1]
    return ("collected" if terminal["manager"]==COLLECTED
            and terminal["ownedProcessAbsent"] is True and terminal["privateSocketsAbsent"] is True
            else "retain")
