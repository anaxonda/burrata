import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("check_apk_jni", pathlib.Path(__file__).with_name("check-apk-jni.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

BRIDGE = '''
const CLASS: &str = "org.burrata.discovery.Login";
fn call(method: &str, sig: &str) -> R { crate::storage::call_class(CLASS, method, sig, &[]) }
#[cfg(not(target_os = "android"))]
fn call(_: &str, _: &str) -> R { Err("no".into()) }
async fn blocking(method: &'static str) -> R { spawn(move || { call(method, "()V") }).await }
// call("commented", "()V")
fn run() {
    let script = r#"{ call("inside a string") }"#;
    blocking("start");
    call(
        "poll",
        "()V",
    );
    crate::storage::call_class("org.burrata.discovery.Restart", "restart", "()V", &[]);
}
'''

DUMP = """Class #0 header:
  Class descriptor  : 'Lorg/burrata/discovery/Login;'
  Direct methods    -
    #0              : (in Lorg/burrata/discovery/Login;)
      name          : 'start'
      type          : '()V'
      access        : 0x0019 (PUBLIC STATIC FINAL)
    #1              : (in Lorg/burrata/discovery/Login;)
      name          : 'poll'
      type          : '()V'
      access        : 0x0011 (PUBLIC FINAL)
""".splitlines()


class CheckApkJni(unittest.TestCase):
    def test_follows_wrappers_and_constants(self):
        self.assertEqual(check.call_sites({"a.rs": BRIDGE}), {
            ("org.burrata.discovery.Login", "start"), ("org.burrata.discovery.Login", "poll"),
            ("org.burrata.discovery.Restart", "restart"),
        })

    def test_no_call_sites_is_a_failure(self):
        with self.assertRaisesRegex(ValueError, "no JNI call sites"):
            check.call_sites({"a.rs": "fn main() {}"})

    def test_an_unreadable_method_name_is_a_failure(self):
        with self.assertRaisesRegex(ValueError, "method name"):
            check.call_sites({"a.rs": 'fn f() { let m = name(); call_class("org.burrata.discovery.A", m, "()V", &[]); }'})

    def test_a_class_reached_another_way_is_a_failure(self):
        with self.assertRaisesRegex(ValueError, "no call site found"):
            check.call_sites({"a.rs": BRIDGE, "b.rs": 'fn f() { env.find_class("org/burrata/discovery/Other"); }'})

    def test_only_defined_static_methods_count(self):
        self.assertEqual(check.static_methods(DUMP), {("org.burrata.discovery.Login", "start")})

    def test_the_real_sources_derive_every_bridge_class(self):
        sites = check.call_sites(check.read_sources())
        self.assertEqual({owner.rsplit(".", 1)[1] for owner, _ in sites},
                         {"AppRestart", "ProviderLogin", "SafLibrary", "StorageExport"})
        self.assertIn(("org.burrata.discovery.SafLibrary", "openSiblingFd"), sites)
        self.assertIn(("org.burrata.discovery.ProviderLogin", "poll"), sites)


if __name__ == "__main__":
    unittest.main()
