// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { confirmDeletion } from "./confirm-deletion";
import { HttpTransport } from "./http-transport";

const result = (value: unknown) => Response.json({ structuredContent: { result: value } });

it.each([1, 2])("confirms the server preview of %i songs by playlist name before sending the token", async count => {
  const entries = [1, 2, 3].map(n => ({ trackId: "t", entryId: String(n) }));
  const removed = entries.slice(0, count);
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ isError: true, structuredContent: { error: { code: "CONFIRMATION_REQUIRED" } } }))
    .mockResolvedValueOnce(result({ requiresConfirmation: true, confirmationToken: "ticket", preview: { planned: { removed } } }))
    .mockResolvedValueOnce(result([{ id: "p", name: "Day & Night" }]))
    .mockResolvedValueOnce(result({ playlistId: "p", removed }));
  const http = new HttpTransport({ fetch, confirmDeletion });
  const args = { playlistId: "p", entries };
  const done = http.call("remove_playlist_entries", args);
  await vi.waitFor(() => expect(document.querySelector("dialog h2")?.textContent).toBe(`Remove ${count} ${count === 1 ? "song" : "songs"} from “Day & Night”?`));
  expect(fetch).toHaveBeenCalledTimes(3);
  const button = document.querySelector<HTMLButtonElement>("dialog .destructive")!;
  expect(button.textContent).toBe("Remove");
  button.click();
  await expect(done).resolves.toEqual({ playlistId: "p", removed });
  expect(JSON.parse(fetch.mock.calls[3]![1].body)).toMatchObject({ arguments: args, confirmationToken: "ticket" });
});

it.each([["delete_track_bookmark", "Delete this bookmark?"], ["remove_radio_station", "Remove this radio station?"], ["unknown_command", "Confirm this change?"]])("does not show command names for %s", async (tool, title) => {
  const done = confirmDeletion({ tool, preview: null });
  expect(document.querySelector("dialog h2")?.textContent).toBe(title);
  expect(document.body.textContent).not.toContain(tool.replaceAll("_", " "));
  document.querySelector<HTMLButtonElement>("dialog button")!.click();
  await expect(done).resolves.toBe(false);
});

it("asks the owner to restore a guest removal in the remote confirmation step", async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ isError: true, structuredContent: { error: { code: "CONFIRMATION_REQUIRED" } } }))
    .mockResolvedValueOnce(result({ requiresConfirmation: true, confirmationToken: "ticket", preview: {} }))
    .mockResolvedValueOnce(result([{ id: "p", name: "Day & Night" }]))
    .mockResolvedValueOnce(result({ restored: true }));
  const http = new HttpTransport({ fetch, confirmDeletion });
  const done = http.call("remove_playlist_entries", { playlistId: "p", undoGuestRemoval: true });
  await vi.waitFor(() => expect(document.querySelector("dialog h2")?.textContent).toBe("Restore songs to “Day & Night”?"));
  const button = document.querySelector<HTMLButtonElement>("dialog .destructive")!;
  expect(button.textContent).toBe("Restore");
  button.click();
  await expect(done).resolves.toEqual({ restored: true });
});
