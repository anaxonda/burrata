#!/usr/bin/env python3
"""Minimal in-memory org.freedesktop.secrets for qualification runs on a PRIVATE session bus.

Usage: DBUS_SESSION_BUS_ADDRESS=<private bus> fake-secret-service.py
Implements just enough of the Secret Service API (default collection, OpenSession with plain or
dh-ietf1024-sha256-aes128-cbc-pkcs7, CreateItem/SearchItems/GetSecret/Delete) for the `keyring` crate,
so an app under test never reaches the user's real keyring. Secrets live only in this process.
"""
import os, sys
import dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib
from cryptography.hazmat.primitives import hashes, padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

P = int("FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF", 16)
BASE = "/org/freedesktop/secrets"
COLL = BASE + "/collection/default"
items = {}      # path -> dict(label, attrs, secret(bytes), ctype)
sessions = {}   # path -> aes key or None
counter = [0]


def nxt():
    counter[0] += 1
    return counter[0]


class Session(dbus.service.Object):
    @dbus.service.method("org.freedesktop.Secret.Session")
    def Close(self):
        sessions.pop(self._object_path, None)


def secret_for(path, session):
    it = items[str(path)]
    key = sessions.get(str(session))
    if key is None:
        return (session, dbus.ByteArray(b""), dbus.ByteArray(it["secret"]), it["ctype"])
    iv = os.urandom(16)
    pad = padding.PKCS7(128).padder()
    enc = Cipher(algorithms.AES(key), modes.CBC(iv)).encryptor()
    data = enc.update(pad.update(it["secret"]) + pad.finalize()) + enc.finalize()
    return (session, dbus.ByteArray(iv), dbus.ByteArray(data), it["ctype"])


class Item(dbus.service.Object):
    @dbus.service.method("org.freedesktop.Secret.Item", in_signature="o", out_signature="(oayays)")
    def GetSecret(self, session):
        return secret_for(self._object_path, session)

    @dbus.service.method("org.freedesktop.Secret.Item", out_signature="o")
    def Delete(self):
        items.pop(self._object_path, None)
        self.remove_from_connection()
        return "/"

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        return self.GetAll(iface)[prop]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        it = items[self._object_path]
        return {"Locked": False, "Attributes": dbus.Dictionary(it["attrs"], signature="ss"),
                "Label": it["label"], "Created": dbus.UInt64(0), "Modified": dbus.UInt64(0)}


def find(attrs):
    return [dbus.ObjectPath(p) for p, it in items.items() if all(it["attrs"].get(k) == v for k, v in attrs.items())]


class Collection(dbus.service.Object):
    @dbus.service.method("org.freedesktop.Secret.Collection", in_signature="a{sv}(oayays)b", out_signature="oo")
    def CreateItem(self, props, secret, replace):
        attrs = {str(k): str(v) for k, v in props.get("org.freedesktop.Secret.Item.Attributes", {}).items()}
        label = str(props.get("org.freedesktop.Secret.Item.Label", ""))
        session, params, value, ctype = secret
        key = sessions.get(str(session))
        raw = bytes(bytearray(value))
        if key is not None:
            dec = Cipher(algorithms.AES(key), modes.CBC(bytes(bytearray(params)))).decryptor()
            un = padding.PKCS7(128).unpadder()
            raw = un.update(dec.update(raw) + dec.finalize()) + un.finalize()
        path = None
        if replace:
            for p in find(attrs):
                path = str(p)
        if path is None:
            path = f"{COLL}/{nxt()}"
            Item(self.connection, path)
        items[path] = {"label": label, "attrs": attrs, "secret": raw, "ctype": str(ctype)}
        print("stored item", label, attrs, f"({len(raw)} bytes)", flush=True)  # never the secret itself
        return dbus.ObjectPath(path), dbus.ObjectPath("/")

    @dbus.service.method("org.freedesktop.Secret.Collection", in_signature="a{ss}", out_signature="ao")
    def SearchItems(self, attrs):
        return find({str(k): str(v) for k, v in attrs.items()})

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        return self.GetAll(iface)[prop]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        return {"Locked": False, "Label": "default", "Items": dbus.Array([dbus.ObjectPath(p) for p in items], signature="o"),
                "Created": dbus.UInt64(0), "Modified": dbus.UInt64(0)}


class Service(dbus.service.Object):
    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="sv", out_signature="vo")
    def OpenSession(self, algorithm, inp):
        path = f"{BASE}/session/s{nxt()}"
        if algorithm == "plain":
            sessions[path] = None
            out = dbus.String("", variant_level=1)
        else:
            priv = int.from_bytes(os.urandom(128), "big") % P
            peer = int.from_bytes(bytes(bytearray(inp)), "big")
            shared = pow(peer, priv, P).to_bytes(128, "big")
            sessions[path] = HKDF(algorithm=hashes.SHA256(), length=16, salt=None, info=b"").derive(shared)
            out = dbus.ByteArray(pow(2, priv, P).to_bytes(128, "big"), variant_level=1)
        Session(self.connection, path)
        return out, dbus.ObjectPath(path)

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="a{ss}", out_signature="aoao")
    def SearchItems(self, attrs):
        return find({str(k): str(v) for k, v in attrs.items()}), []

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="ao", out_signature="aoo")
    def Unlock(self, objs):
        return objs, dbus.ObjectPath("/")

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="ao", out_signature="aoo")
    def Lock(self, objs):
        return [], dbus.ObjectPath("/")

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="s", out_signature="o")
    def ReadAlias(self, name):
        return dbus.ObjectPath(COLL if name == "default" else "/")

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="so")
    def SetAlias(self, name, coll):
        pass

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="a{sv}s", out_signature="oo")
    def CreateCollection(self, props, alias):
        return dbus.ObjectPath(COLL), dbus.ObjectPath("/")

    @dbus.service.method("org.freedesktop.Secret.Service", in_signature="aoo", out_signature="a{o(oayays)}")
    def GetSecrets(self, paths, session):
        return {dbus.ObjectPath(p): secret_for(p, session) for p in paths if str(p) in items}

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        return self.GetAll(iface)[prop]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        return {"Collections": dbus.Array([dbus.ObjectPath(COLL)], signature="o")}


def main():
    addr = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
    if not addr.startswith("unix:path=") or "/run/user/" in addr:
        sys.exit("refusing to run: DBUS_SESSION_BUS_ADDRESS must be a private bus, not the user's session bus")
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    name = dbus.service.BusName("org.freedesktop.secrets", bus, do_not_queue=True)
    Service(bus, BASE)
    Collection(bus, COLL)
    Collection(bus, BASE + "/aliases/default")
    print("fake secret service ready", flush=True)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
