<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import { onMount } from "svelte";
  import { call, listen, desktop } from "./lib/api";
  import type { Track } from "./lib/types";
  import InfoPopover from "./InfoPopover.svelte";
  import ListHeader from "./ListHeader.svelte";
  import type { ListFilterSpec } from "./lib/list-filters";
  type Item={id:string;kind:string;state:string;nextCheck:number;lastChecked?:number;jobId?:string;request:{track:Track;requiresLossless:boolean}};
  let {onReview,onCount=()=>{}}:{onReview:(track:Track)=>void;onCount?:(count:number)=>void}=$props();
  let items=$state<Item[]>([]),filter=$state("all"),message=$state("");
  const filterSpec:ListFilterSpec={id:"waiting-downloads",extras:[{id:"state",label:"Requests",section:"show",none:"all",choices:[{id:"all",label:"All requests"},{id:"waiting",label:"Waiting for source"},{id:"upgrade",label:"Lossless upgrades"},{id:"review",label:"Needs review"},{id:"paused",label:"Paused"}]}]};
  const active=$derived(items.filter(item=>!["completed","cancelled","queued"].includes(item.state)));
  const visible=$derived(active.filter(item=>filter==="all" || (filter==="upgrade" ? item.kind==="upgrade" : item.state===filter)));
  const label=(item:Item)=>item.state==="paused"?"Paused":item.state==="review"?"Needs review":item.state==="checking"?"Checking Soulseek…":item.state==="queued"?"Source found · queued for download":item.kind==="upgrade"?"Downloaded · looking for lossless":"Waiting for source";
  let root=$state<HTMLElement>();
  function dismissMenus(event:MouseEvent){for(const menu of root?.querySelectorAll<HTMLDetailsElement>("details[open]")??[]){if(event.target instanceof Node && !menu.contains(event.target))menu.open=false;}}
  function closeMenus(){for(const menu of root?.querySelectorAll<HTMLDetailsElement>("details[open]")??[]){const focused=menu.contains(document.activeElement);menu.open=false;if(focused)menu.querySelector("summary")?.focus();}}
  function act(event:MouseEvent,action:()=>Promise<void>){const menu=(event.currentTarget as HTMLElement).closest("details");if(menu)menu.open=false;void action();}
  let revision=0;
  async function refresh(){const request=++revision;try{const result=await call<Item[]>("list_download_watches");if(request!==revision)return;items=result;onCount(result.filter(item=>!["completed","cancelled","queued"].includes(item.state)).length);}catch{message="Could not load waiting downloads.";}}
  async function control(item:Item,action:string){try{await call("control_download_watch",{id:item.id,action});message="";await refresh();}catch(error){message=String(error);}}
  async function choose(item:Item){try{if(item.state!=="paused" && item.state!=="review") await call("control_download_watch",{id:item.id,action:"pause"});await refresh();onReview(item.request.track);}catch(error){message=String(error);}}
  onMount(()=>{if(!desktop())return;let disposed=false;let stop:undefined|(()=>void);void listen("download-watches-changed",()=>void refresh()).then(fn=>{if(disposed)fn();else stop=fn;}).catch(()=>{message="Waiting download updates are unavailable. Reopen Downloads to refresh.";});void refresh();return()=>{disposed=true;revision++;stop?.();};});
</script>
<svelte:window onclick={dismissMenus} onkeydown={(event)=>{if(event.key==="Escape")closeMenus();}} />
{#if active.length || message}
<section bind:this={root} class="download-watches" aria-label="Waiting downloads and lossless checks">
  <header><h2>Waiting and upgrades {#if active.length || !message}<small>{active.length}</small>{/if}</h2><InfoPopover label="About waiting downloads and lossless checks">These requests check Soulseek periodically while Burrata is open. Waiting does not use a transfer slot. Lossless checks keep your existing download playable. A source must meet the original recording and quality rules; uncertain results need review. Pausing or cancelling a check keeps any downloaded copy.</InfoPopover>
    <span class="watch-filter"><ListHeader compact listName="waiting downloads" ariaLabel="Filter waiting downloads" spec={filterSpec} resultCount={visible.length} noun="request"
      bind:filter={()=>({sort:"",dir:"asc" as const,show:[],sources:[],types:[],length:"" as const,view:"",group:"",extras:{state:filter}}), next=>{filter=next.extras.state??"all";}} /></span>
  </header>
  {#if message}<p role="status">{message}</p>{/if}
  {#each visible as item(item.id)}
    <article><div><strong>{item.request.track.title}</strong><p>{item.request.track.artist}</p><small>{label(item)}</small>{#if item.state==="waiting"}<small>{item.nextCheck*1000 <= Date.now() ? "Queued for a check" : `Next check ${new Date(item.nextCheck*1000).toLocaleString()}`}</small>{/if}</div>
      <details use:dismissDetails><summary class="dropdown-trigger" aria-label={`More actions for ${item.request.track.title}`} title="More actions"><MenuIcon name="more" /></summary><div class="watch-menu dropdown-menu">
        {#if item.state!=="queued"}<button class="dropdown-option" onclick={(event)=>act(event,()=>control(item,item.state==="paused"?"resume":"check"))}>{item.state==="paused"?"Resume checks":"Check now"}</button>{/if}
        <button class="dropdown-option" onclick={(event)=>act(event,()=>choose(item))}>Choose source…</button>
        {#if item.state!=="paused"}<button class="dropdown-option" onclick={(event)=>act(event,()=>control(item,"pause"))}>Pause</button>{/if}
        <button class="dropdown-option" onclick={(event)=>act(event,()=>control(item,"cancel"))}>Cancel request</button>
      </div></details>
    </article>
  {/each}
  {#if !visible.length && (active.length || !message)}<p>No requests match this filter.</p>{/if}
</section>
{/if}
<style>
.download-watches{padding:16px 20px;border-bottom:1px solid var(--line)}header{display:flex;align-items:center;gap:10px;flex-wrap:wrap}h2{font-size:14px;margin:0}h2 small{display:inline;margin-left:6px;font-weight:400;color:var(--muted)}.watch-filter{margin-left:auto}article{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 0;border-top:1px solid var(--line)}article:first-of-type{margin-top:12px}article>div{min-width:0}strong,p,small{overflow-wrap:anywhere}p{margin:4px 0;color:var(--muted);font-size:12px}small{display:block;color:var(--muted);font-size:11px}details{position:relative;align-self:flex-start}
summary{display:grid;place-items:center;width:34px;height:34px;padding:0;cursor:pointer;list-style:none;font-size:18px}
summary::-webkit-details-marker{display:none}
.watch-menu{position:absolute;right:0;top:calc(100% + 4px);z-index:20;min-width:160px}
</style>
