import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

// Chromium MV3 service worker shape: only `chrome`, scripts pulled in with importScripts, state kept
// in storage across worker restarts. Firefox for Android runs the same file as a background script.
const read=name=>readFileSync(new URL(`../${name}`,import.meta.url),'utf8');
function serviceWorker({stored={},nativeAvailable=false}={}){
  const local={...stored},fetches=[];
  let listener;
  const chromeApi={
    action:{setBadgeText(){},setBadgeBackgroundColor(){}},
    storage:{local:{get:async()=>local,set:async value=>Object.assign(local,value),remove:async key=>{delete local[key];}},session:{get:async()=>({}),set:async()=>{}}},
    runtime:{getURL:path=>`chrome-extension://test/${path}`,onInstalled:{addListener(){}},onMessage:{addListener(fn){listener=fn;}},...(nativeAvailable?{connectNative(){throw new Error('no host');}}:{})},
    tabs:{onRemoved:{addListener(){}}},windows:{},permissions:{contains:async()=>true},
    contextMenus:{removeAll:async()=>{},create(){},onClicked:{addListener(){}}},
    alarms:{create(){},onAlarm:{addListener(){}}},scripting:{},
  };
  const context=vm.createContext({chrome:chromeApi,URL,TextEncoder,Map,Promise,AbortController,setTimeout,clearTimeout,setInterval:()=>0,crypto:{randomUUID:()=>'x'},
    fetch:async(url,options)=>{if(String(url).startsWith('chrome-extension:'))return {ok:false,status:404,text:async()=>''};fetches.push({url,options});return {status:200,text:async()=>JSON.stringify({isError:false,structuredContent:{result:{tools:[]}},token:'device-token',deviceId:'d',tier:'manage'})};},
    importScripts:(...names)=>{for(const name of names)vm.runInContext(read(name),context,{filename:name});},
    BurrataSpotifyAuth:{loadRegistry:async()=>({}),totp:async()=>'1'}});
  vm.runInContext(read('background.js'),context,{filename:'background.js'});
  return {local,fetches,send:(message,sender={})=>new Promise(resolve=>listener(message,sender,resolve))};
}

test('service worker without native messaging loads the app-link transport and reports an unlinked state',async()=>{
  const worker=serviceWorker();
  const status=await worker.send({type:'status'});
  assert.equal(status.ok,true);assert.equal(status.linked,false);assert.equal(status.nativeAvailable,false);
  assert.match(status.error,/link the Burrata app/i);
});

test('service worker links to the app, stores the token and survives a restart',async()=>{
  const popup={url:'chrome-extension://test/popup.html'};
  const worker=serviceWorker();
  const linked=await worker.send({type:'linkApp',base:'7438',code:'1234 5678'},popup);
  assert.equal(linked.ok,true,linked.error);assert.equal(linked.linked,true);
  assert.equal(worker.fetches[0].url,'http://127.0.0.1:7438/v1/pair/device');
  assert.equal(worker.fetches[1].options.headers.authorization,'Bearer device-token');
  assert.deepEqual({...worker.local.daemonLink},{base:'http://127.0.0.1:7438',token:'device-token'});
  const restarted=serviceWorker({stored:{daemonLink:worker.local.daemonLink}});
  const status=await restarted.send({type:'status'});
  assert.equal(status.linked,true);assert.equal(status.connected,true);assert.equal(status.linkBase,'http://127.0.0.1:7438');
  assert.equal((await restarted.send({type:'linkApp',base:'7438',code:'1'},{})).ok,false,'only the popup may link');
  const unlinked=await restarted.send({type:'unlinkApp'},popup);
  assert.equal(unlinked.linked,false);assert.equal(restarted.local.daemonLink,undefined);
});

test('a linked companion prefers the app link even where native messaging exists',async()=>{
  const worker=serviceWorker({nativeAvailable:true,stored:{daemonLink:{base:'https://burrata.example.ts.net:7437',token:'t'}}});
  const status=await worker.send({type:'status'});
  assert.equal(status.linked,true);assert.equal(status.nativeAvailable,true);
  assert.equal(worker.fetches[0].url,'https://burrata.example.ts.net:7437/v1/call');
});
