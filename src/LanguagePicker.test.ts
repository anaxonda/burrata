// @vitest-environment jsdom
// @ts-expect-error Browser runtime under jsdom
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { describe,it,expect,vi } from "vitest";
// @ts-expect-error Browser runtime under jsdom
vi.mock("svelte",async()=>await import("../node_modules/svelte/src/index-client.js"));
import LanguagePicker from "./LanguagePicker.svelte";
async function settle(){await tick();for(let i=0;i<8;i++)await Promise.resolve();await tick();}
describe("LanguagePicker",()=>{
  it("searches standard language names and selects a language code",async()=>{
    const target=document.createElement("div");document.body.append(target);const change=vi.fn(async()=>{});const app=mount(LanguagePicker,{target,props:{value:"en",onChange:change}});
    try {
      target.querySelector<HTMLButtonElement>('[aria-label="Translation language"]')!.click();await settle();
      const twi = [...target.querySelectorAll('[role="option"]')].find(option => option.querySelector("small")?.textContent === "tw");
      expect(twi?.querySelector("span")?.textContent).toBe("Twi");
      const input=target.querySelector<HTMLInputElement>('input')!;input.value="bulgar";input.dispatchEvent(new Event("input",{bubbles:true}));await settle();
      const choices=target.querySelectorAll<HTMLButtonElement>('[role="option"]');expect(choices).toHaveLength(1);expect(choices[0]!.textContent).toContain("Bulgarian");choices[0]!.click();await settle();expect(change).toHaveBeenCalledWith("bg");expect(target.querySelector('[role="listbox"]')).toBeNull();
    } finally {await unmount(app);target.remove();}
  });
  it("closes with its x, with Escape and with a press outside",async()=>{
    const target=document.createElement("div");document.body.append(target);const app=mount(LanguagePicker,{target,props:{value:"en",onChange:vi.fn()}});
    const trigger=target.querySelector<HTMLButtonElement>('[aria-label="Translation language"]')!;
    const ways=[
      ()=>target.querySelector<HTMLButtonElement>('[aria-label="Close translation languages"]')!.click(),
      ()=>target.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true})),
      ()=>document.body.dispatchEvent(new MouseEvent("pointerdown",{bubbles:true})),
    ];
    try {
      for(const close of ways){
        trigger.click();await settle();expect(target.querySelector('[role="listbox"]')).not.toBeNull();
        close();await settle();expect(target.querySelector('[role="listbox"]')).toBeNull();
      }
    } finally {await unmount(app);target.remove();}
  });
});
