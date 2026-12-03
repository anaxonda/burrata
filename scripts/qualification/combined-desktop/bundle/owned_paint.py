"""Bind existing capture to one admitted main WebView without retaining PNGs."""
from observe import load_driver

TRANSPORT = "51f0d2bbdc52c72de59cf2f04fdc1b2d314ef2840bf7c3844e34f640d74fa6c8"
CAPTURE = "932940949cd4a95fb8e0a8d4636941e33aaf6b91f9fb11d4bf212feeb7cf0c45"
PAINT = "85da4ddf90d970b19dd01d69a9d4a7e43acb40aeaa321df513c2d869a47baabe"


def bind(session, directory):
    transport = load_driver(directory / "main-ui-capture.py", TRANSPORT)
    capture = load_driver(directory / "scroll-capture.py", CAPTURE)
    paint = load_driver(directory / "scroll-paint.py", PAINT)

    def owned_png():
        port, token = session.owned_read_endpoint()
        png = transport.capture(port, token)
        if session.owns_session() is not True:
            raise ValueError("Lost owner during paint capture")
        return png

    def guard():
        if session.owns_session() is not True:
            raise ValueError("Paint owner unavailable")

    def frame(scope, arm, read_surface, matches_scope):
        return capture.capture_frame(scope, arm, read_surface, owned_png, guard, matches_scope, paint)

    return frame, paint
