"""One bounded authenticated navigation to the synthetic local collection."""
import http.client
import json

COLLECTION = "9b1ab49a-f108-4b65-ae21-39ba45287752"


def open_collection(port, token):
    assert type(port) is int and 0 < port <= 65535
    payload = json.dumps({"name": "navigate_ui", "arguments": {"collectionId": COLLECTION}})
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=18)
    try:
        connection.request("POST", "/automation/call", body=payload,
                           headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with connection.getresponse() as response:
            assert response.status == 200
            data = response.read(16385)
            assert len(data) <= 16384
        envelope = json.loads(data)
        assert envelope.get("isError") is False
        status = envelope["structuredContent"]["result"]
        assert status["status"] == "complete" and status["targetKind"] == "local_playlist"
        assert status["destination"] == status["collectionId"] == COLLECTION
        assert type(status["trackCount"]) is int and status["trackCount"] == 2
        assert type(status["collectionRevision"]) is str and 0 < len(status["collectionRevision"]) <= 128
    finally:
        connection.close()
