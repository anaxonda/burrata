import { describe, expect, it, vi } from "vitest";
import { NativePlaybackBridge, nativeSnapshotFailure } from "./native-playback";
import type { NativePlaybackSnapshot, Track } from "./types";

const track: Track = { id:"a", provider:"local", providerId:"a", sourceUrl:"file:///a", artist:"Artist", title:"Track", favorite:false, provenance:{} };
function snapshot(revision:number,generation=2):NativePlaybackSnapshot {
  return {engine:"native",revision,generation,status:"playing",trackId:"a",track,candidate:null,queue:[track],currentIndex:0,paused:false,position:0,duration:10,volume:.8,canSeek:true,canVolume:true,shuffle:false,repeat:"off",playerMessage:"",quality:{}};
}

describe("native transition ownership", () => {
  it("keeps a bounded queue page and logical count on state-only updates", () => {
    const bridge = new NativePlaybackBridge(vi.fn() as never, vi.fn() as never);
    const page = {...snapshot(1), currentIndex: 18700, queueRevision: 4, entryId: "selected",
      queueEntryIds: ["selected"], queueTotal: 19736, queueOffset: 18700, queueLimit: 1, queueHasMore: true};
    expect(bridge.acceptSnapshot(page)).toBe(true);
    const tick = {...snapshot(2), currentIndex: 18700, entryId: "selected", queueRevision: 4, queue: undefined};
    expect(bridge.acceptSnapshot(tick)).toBe(true);
    expect(bridge.snapshot).toMatchObject({queue: [track], queueEntryIds: ["selected"], queueTotal: 19736,
      queueOffset: 18700, queueLimit: 1, queueHasMore: true, currentIndex: 18700});
  });

  it("hydrates a changed queue even when a newer position arrives before the full response", async () => {
    const handlers=new Map<string,(event:{payload:unknown})=>void>();
    let respond!: (value:NativePlaybackSnapshot)=>void;
    const initial={...snapshot(3),queueRevision:1};
    const invoke=vi.fn().mockResolvedValueOnce(initial).mockImplementationOnce(()=>new Promise<NativePlaybackSnapshot>(resolve=>{respond=resolve;}));
    const listen=vi.fn(async<T>(event:string,handler:(event:{payload:T})=>void)=>{handlers.set(event,handler as (event:{payload:unknown})=>void);return ()=>{};});
    const bridge=new NativePlaybackBridge(invoke as never,listen as never);
    await bridge.initialize(()=>{},()=>{});
    const replacement={...snapshot(4),queueRevision:2,queue:[track,{...track,id:"next"}]};
    const {queue:omitted,...delta}=replacement;
    handlers.get("native-playback-state")?.({payload:delta});
    handlers.get("native-playback-position")?.({payload:{generation:2,revision:5,position:4}});
    respond(replacement);
    await Promise.resolve();await Promise.resolve();
    expect(bridge.snapshot).toMatchObject({queueRevision:2,revision:5,position:4});
    expect(bridge.snapshot?.queue).toEqual(replacement.queue);
    bridge.dispose();
  });
  it("applies a newer pause state even if a later position event was delivered first", async () => {
    const handlers=new Map<string,(event:{payload:unknown})=>void>();
    const listen=vi.fn(async<T>(event:string,handler:(event:{payload:T})=>void)=>{handlers.set(event,handler as (event:{payload:unknown})=>void);return ()=>{};});
    const bridge=new NativePlaybackBridge(vi.fn().mockResolvedValue(snapshot(3)) as never,listen as never);
    await bridge.initialize(()=>{},()=>{});
    handlers.get("native-playback-position")?.({payload:{generation:2,revision:5,position:4}});
    handlers.get("native-playback-state")?.({payload:{...snapshot(4),status:"paused",paused:true,position:3.8}});
    expect(bridge.snapshot).toMatchObject({status:"paused",paused:true,position:4,revision:5});
    bridge.dispose();
  });
  it("keeps initial queue hydration independent from a newer position revision", async () => {
    const handlers=new Map<string,(event:{payload:unknown})=>void>();
    const replacement={...snapshot(4),queueRevision:2,queue:[track,{...track,id:"next"}]};
    const invoke=vi.fn(async()=>{
      handlers.get("native-playback-state")?.({payload:{...snapshot(3),queueRevision:1}});
      handlers.get("native-playback-position")?.({payload:{generation:2,revision:5,position:4}});
      return replacement;
    });
    const listen=vi.fn(async<T>(event:string,handler:(event:{payload:T})=>void)=>{handlers.set(event,handler as (event:{payload:unknown})=>void);return ()=>{};});
    const bridge=new NativePlaybackBridge(invoke as never,listen as never);
    const result=await bridge.initialize(()=>{},()=>{});
    expect(result).toMatchObject({queueRevision:2,revision:5,position:4});
    expect(result.queue).toEqual(replacement.queue);
    bridge.dispose();
  });
  it("forwards a bounded transition only for the current queue and rejects stale updates", () => {
    const bridge = new NativePlaybackBridge(vi.fn(), vi.fn());
    const initial = {...snapshot(5), entryId:"a", queue:[track,track], queueEntryIds:["a","b"], queueRevision:3, transition:{fromEntryId:"a",toEntryId:"b",progress:.5,private:"hidden"}};
    expect(bridge.acceptSnapshot(initial)).toBe(true);
    expect(bridge.snapshot?.transition).toEqual({fromEntryId:"a",toEntryId:"b",progress:.5});
    expect(bridge.acceptSnapshot({...initial,revision:4,transition:null})).toBe(false);
    expect(bridge.snapshot?.transition?.progress).toBe(.5);
    expect(bridge.acceptSnapshot({...initial,revision:6,transition:{fromEntryId:"a",toEntryId:"c",progress:2}})).toBe(true);
    expect(bridge.snapshot?.transition).toBeNull();
  });
});

describe("NativePlaybackBridge", () => {
  it("retains the same queue array for state-only events and replaces it on queue changes", async () => {
    const initial={...snapshot(3),queueRevision:1};
    const invoke=vi.fn(async()=>initial);
    const listen=vi.fn(async()=>()=>{});
    const bridge=new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    await bridge.initialize(()=>{},()=>{});
    const queue=bridge.snapshot!.queue;
    const {queue:omitted,...delta}={...snapshot(4),queueRevision:1,status:"buffering" as const};
    expect(bridge.acceptSnapshot(delta)).toBe(true);
    expect(bridge.snapshot!.queue).toBe(queue);
    expect(bridge.snapshot!.status).toBe("buffering");
    const replacement={...snapshot(5),queueRevision:2,queue:[{...track,id:"new"}]};
    bridge.acceptSnapshot(replacement);
    expect(bridge.snapshot!.queue).toBe(replacement.queue);
  });

  it("merges a state-only event arriving before the initial queue response", async () => {
    const handlers=new Map<string,(event:{payload:unknown})=>void>();
    const initial={...snapshot(3),queueRevision:1};
    const invoke=vi.fn(async()=>{
      const {queue:omitted,...delta}={...snapshot(4),queueRevision:1,status:"paused" as const};
      handlers.get("native-playback-state")?.({payload:delta});
      return initial;
    });
    const listen=vi.fn(async<T>(event:string,handler:(event:{payload:T})=>void)=>{handlers.set(event,handler as (event:{payload:unknown})=>void);return ()=>{};});
    const bridge=new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    const states:NativePlaybackSnapshot[]=[];
    const result=await bridge.initialize(s=>states.push(s),()=>{});
    expect(result.revision).toBe(4);
    expect(result.status).toBe("paused");
    expect(result.queue).toBe(initial.queue);
    expect(states.map(s=>s.revision)).toEqual([4]);
  });

  it("uses the native command envelope and ignores stale state and position events", async () => {
    const handlers = new Map<string,(event:{payload:unknown})=>void>();
    const invoke = vi.fn(async <T>(command:string,_args?:Record<string,unknown>) => (command === "get_playback_snapshot" ? snapshot(3) : undefined) as T);
    const listen = vi.fn(async <T>(event:string,handler:(event:{payload:T})=>void) => { handlers.set(event,handler as (event:{payload:unknown})=>void); return vi.fn(); });
    const bridge = new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    const states:NativePlaybackSnapshot[]=[]; const positions:number[]=[];
    await bridge.initialize(value=>states.push(value),value=>positions.push(value.position));
    handlers.get("native-playback-state")?.({payload:snapshot(4)});
    handlers.get("native-playback-state")?.({payload:snapshot(2)});
    handlers.get("native-playback-position")?.({payload:{generation:1,position:9}});
    handlers.get("native-playback-position")?.({payload:{generation:2,revision:5,position:5,chapter:{title:"Verse",startSeconds:30,endSeconds:40},quality:{codec:"FLAC"}}});
    await bridge.command({action:"seek",position:5});
    expect(states.map(value=>value.revision)).toEqual([3,4]);
    expect(positions).toEqual([5]);
    expect(bridge.snapshot).toMatchObject({revision:5,chapter:{title:"Verse"},quality:{codec:"FLAC"}});
    expect(invoke).toHaveBeenLastCalledWith("playback_command",{command:{action:"seek",position:5}});
  });

  it("desktop sends a long list as its view, never the rows (shared with the daemon path)", async () => {
    const invoke = vi.fn(async <T>() => undefined as T);
    const bridge = new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],vi.fn() as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    const fromView = {view:"library",sortField:"title",direction:"asc",query:"",startTrackId:"t9"};
    await bridge.command({action:"play",tracks:[{id:"t9"} as never],index:0,fromView});
    expect(invoke).toHaveBeenLastCalledWith("playback_command",{command:{action:"play",tracks:[{id:"t9"}],index:0,fromView}});
  });

  it("subscribes before fetching and keeps a newer event over the initial response", async () => {
    const handlers = new Map<string,(event:{payload:unknown})=>void>();
    const invoke = vi.fn(async <T>(command:string) => {
      if (command === "get_playback_snapshot") {
        handlers.get("native-playback-state")?.({payload:snapshot(8)});
        return snapshot(6) as T;
      }
      return undefined as T;
    });
    const listen = vi.fn(async <T>(event:string,handler:(event:{payload:T})=>void) => {
      handlers.set(event,handler as (event:{payload:unknown})=>void);
      return vi.fn();
    });
    const bridge = new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    const revisions:number[]=[];
    const result=await bridge.initialize(value=>revisions.push(value.revision),()=>{});
    expect(listen.mock.invocationCallOrder[0]).toBeLessThan(invoke.mock.invocationCallOrder[0]!);
    expect(result.revision).toBe(8);
    expect(bridge.snapshot?.revision).toBe(8);
    expect(revisions).toEqual([8]);
  });

  it("applies a newer initial response when an older event arrives during the query", async () => {
    const handlers = new Map<string,(event:{payload:unknown})=>void>();
    const invoke = vi.fn(async <T>(command:string) => {
      if (command === "get_playback_snapshot") {
        handlers.get("native-playback-state")?.({payload:snapshot(6)});
        return snapshot(8) as T;
      }
      return undefined as T;
    });
    const listen = vi.fn(async <T>(event:string,handler:(event:{payload:T})=>void) => {
      handlers.set(event,handler as (event:{payload:unknown})=>void);
      return vi.fn();
    });
    const bridge = new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    const revisions:number[]=[];
    const result=await bridge.initialize(value=>revisions.push(value.revision),()=>{});
    expect(result.revision).toBe(8);
    expect(bridge.snapshot?.revision).toBe(8);
    expect(revisions).toEqual([6,8]);
  });

  it("rejects a disposed initialization and releases a subscription that arrives late", async () => {
    const pending: ((stop: () => void) => void)[] = [];
    const stopState = vi.fn(), stopPosition = vi.fn(), state = vi.fn(), invoke = vi.fn(async () => snapshot(1));
    const bridge = new NativePlaybackBridge(invoke as never,
      vi.fn(() => new Promise<() => void>(resolve => pending.push(resolve))) as never);
    const initializing = bridge.initialize(state, () => {});
    expect(pending).toHaveLength(2);
    const rejected = expect(initializing).rejects.toThrow("cancelled");
    pending[1](stopPosition);
    await Promise.resolve();
    expect(invoke).not.toHaveBeenCalled();
    bridge.dispose();
    pending[0](stopState);
    await rejected;
    expect(stopState).toHaveBeenCalledOnce();
    expect(stopPosition).toHaveBeenCalledOnce();
    expect(invoke).not.toHaveBeenCalled();
    expect(state).not.toHaveBeenCalled();
  });

  it("ignores obsolete native events and snapshot responses after reinitialization", async () => {
    const handlers: ((event: {payload: any}) => void)[] = [];
    let finishOld!: (value: NativePlaybackSnapshot) => void;
    const oldState = vi.fn(), newState = vi.fn();
    const invoke = vi.fn().mockImplementationOnce(() => new Promise(resolve => { finishOld = resolve; }))
      .mockResolvedValue(snapshot(3));
    const stops: ReturnType<typeof vi.fn>[] = [];
    const bridge = new NativePlaybackBridge(invoke as never, vi.fn(async (_event, handler) => {
      handlers.push(handler); const stop = vi.fn(); stops.push(stop); return stop;
    }) as never);
    const old = bridge.initialize(oldState, () => {});
    const rejected = expect(old).rejects.toThrow("cancelled");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    await bridge.initialize(newState, () => {});
    handlers[0]({payload: snapshot(100)});
    handlers[1]({payload: {generation:2,revision:101,position:9}});
    finishOld(snapshot(102));
    await rejected;
    expect(bridge.snapshot).toMatchObject({revision:3,position:0});
    expect(oldState).not.toHaveBeenCalled();
    expect(stops.slice(2).every(stop => stop.mock.calls.length === 0)).toBe(true);
    bridge.dispose();
  });

  it("cleans up an earlier listener when a later subscription fails", async () => {
    const stopState=vi.fn();
    const invoke=vi.fn(async <T>()=>snapshot(1) as T);
    const listen=vi.fn(async <T>(event:string,_handler:(event:{payload:T})=>void)=>{
      if(event==="native-playback-position")throw new Error("event connection failed");
      return stopState;
    });
    const bridge=new NativePlaybackBridge(invoke as unknown as ConstructorParameters<typeof NativePlaybackBridge>[0],listen as unknown as ConstructorParameters<typeof NativePlaybackBridge>[1]);
    await expect(bridge.initialize(()=>{},()=>{})).rejects.toThrow("event connection failed");
    expect(stopState).toHaveBeenCalledOnce();
    expect(bridge.snapshot).toBeNull();
  });
});


describe("native typed failure compatibility", () => {
  it("prefers typed detail over legacy text and ignores stale failures outside failed status", () => {
    const failure = {category:"network", stage:"transport", scope:"global", retryable:true} as const;
    const current = {...snapshot(12), status:"failed" as const, playerMessage:"Private video", failure};
    expect(nativeSnapshotFailure(current)).toBe(failure);
    expect(nativeSnapshotFailure({...current, status:"playing"})).toBeNull();
    expect(nativeSnapshotFailure({...current, failure:undefined})).toMatchObject({category:"source_private", scope:"recording", retryable:false});
  });
  it("retains normalized failure detail through queue-omitted bridge updates", async () => {
    const bridge = new NativePlaybackBridge(vi.fn() as never, vi.fn() as never);
    bridge.acceptSnapshot({...snapshot(2), queueRevision:1});
    const failure = {category:"source_access", stage:"extraction", scope:"source", retryable:true, httpStatus:403} as const;
    const {queue:omitted, ...failed} = {...snapshot(3), queueRevision:1, status:"failed" as const, failure};
    expect(bridge.acceptSnapshot(failed)).toBe(true);
    expect(bridge.snapshot?.failure).toBe(failure);
    const {queue:alsoOmitted, ...playing} = {...snapshot(4), queueRevision:1};
    bridge.acceptSnapshot(playing);
    expect(bridge.snapshot?.failure).toBeNull();
  });
});

it("shows a failed native stream as stopped even when an older backend leaves paused false", () => {
  const bridge = new NativePlaybackBridge(vi.fn() as never, vi.fn() as never);
  bridge.acceptSnapshot({...snapshot(1), status:"failed", paused:false});
  expect(bridge.snapshot?.paused).toBe(true);
  expect(bridge.snapshot?.status).toBe("failed");
});
