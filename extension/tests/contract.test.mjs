import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {execFileSync} from 'node:child_process';
import {existsSync} from 'node:fs';

const read=path=>readFileSync(new URL(path,import.meta.url),'utf8');
const commands=new Map(read('../../crates/burrata-service/data/commands.json').split('\n')
  .map(line=>line.trim().replace(/,$/,'')).filter(line=>line.startsWith('{"name"'))
  .map(line=>{const spec=JSON.parse(line);return [spec.name,spec];}));
assert.ok(commands.size>400,'commands.json parsed');

const transportSource=read('../daemon-transport.js');
function transport(){
  const context=vm.createContext({URL,AbortController,setTimeout,clearTimeout,JSON,Error,fetch:async()=>{throw new Error('unexpected network');}});
  vm.runInContext(transportSource,context);
  return context.BurrataDaemonTransport;
}

// Every request the app-link transport can make, with the daemon replying like the real one.
async function captureCalls(){
  const D=transport(),calls=[];
  const fetcher=async(url,options)=>{
    const body=JSON.parse(options.body);calls.push({url,body,authorization:options.headers.authorization});
    const results={
      get_capabilities:{tools:[]},
      list_playlists:{items:[{playlist:{id:'p1',name:'One'}}],hasMore:false},
      preview_browser_snapshot:{previewId:'11111111-1111-4111-8111-111111111111',capturedCount:1},
      preview_collection_import:{previewId:'22222222-2222-4222-8222-222222222222'},
      apply_collection_import:{id:'i1',capturedCount:1},
    };
    return {status:200,text:async()=>JSON.stringify({isError:false,structuredContent:{result:results[body.name]}})};
  };
  const link={base:'http://127.0.0.1:7438',token:'t'};
  await D.handle({type:'heartbeat'},link,fetcher);
  await D.handle({type:'listTargetCollections'},link,fetcher);
  await D.handle({type:'import',snapshot:{provider:'beatport'}},link,fetcher);
  await D.handle({type:'import',preview:true,snapshot:{provider:'beatport'}},link,fetcher);
  await D.handle({type:'importAlbumCollection',sourceUrl:'https://x.bandcamp.com/',title:'t',albumUrls:['https://x.bandcamp.com/album/a']},link,fetcher);
  await D.handle({type:'applyImportPreview',previewId:'33333333-3333-4333-8333-333333333333'},link,fetcher);
  return {D,calls};
}

test('app-link transport only calls tools that exist in commands.json, with schema-valid arguments',async()=>{
  const {D,calls}=await captureCalls();
  assert.ok(calls.length>=8);
  const used=new Set();
  for(const {url,body,authorization} of calls){
    assert.equal(url,'http://127.0.0.1:7438/v1/call');
    assert.equal(authorization,'Bearer t');
    const spec=commands.get(body.name);
    assert.ok(spec,`${body.name} is missing from commands.json (renamed or merged?)`);
    used.add(body.name);
    // The app owner tier (Android: manage) may call these; nothing needs admin.
    assert.ok(['read','control','manage'].includes(spec.scope),`${body.name} scope ${spec.scope}`);
    const schema=spec.inputSchema,known=Object.keys(schema.properties||{});
    for(const key of Object.keys(body.arguments))assert.ok(known.includes(key),`${body.name} has no argument ${key}`);
    for(const key of schema.required||[])assert.ok(key in body.arguments,`${body.name} requires ${key}`);
  }
  assert.deepEqual([...used].sort(),Object.values(D.TOOLS).sort(),'every declared tool is exercised and nothing else is called');
});

test('app-link transport refuses non-loopback addresses and reports envelope errors',async()=>{
  const D=transport();
  assert.equal(D.normalizeBase(''),'http://127.0.0.1:7438');
  assert.equal(D.normalizeBase('7500'),'http://127.0.0.1:7500');
  assert.equal(D.normalizeBase('http://localhost:7438/'),'http://localhost:7438');
  assert.equal(D.normalizeBase('https://burrata.example.ts.net:7437/'),'https://burrata.example.ts.net:7437');
  assert.equal(D.hostPermission('https://burrata.example.ts.net:7437'),'https://burrata.example.ts.net/*');
  assert.equal(D.hostPermission('7438'),'http://127.0.0.1/*');
  for(const bad of ['http://192.168.1.5:7438','http://example.com','http://user@127.0.0.1:7438','http://127.0.0.1:7438/x','https://user:p@example.com','ftp://127.0.0.1'])
    assert.throws(()=>D.normalizeBase(bad),/Use http|Enter the app address/);
  const refused=async()=>({status:200,text:async()=>JSON.stringify({isError:true,content:[{type:'text',text:'no'}],structuredContent:{error:{code:'UNSUPPORTED',message:'Collection imports are unavailable on this host'}}})});
  await assert.rejects(D.handle({type:'import',snapshot:{}},{base:'http://127.0.0.1:7438',token:'t'},refused),error=>error.code==='UNSUPPORTED'&&/unavailable/.test(error.message));
  await assert.rejects(D.handle({type:'poll'},{base:'http://127.0.0.1:7438',token:'t'},refused),/desktop app browser host/);
  const paired=await D.pair('7438','abc',async(url,options)=>{assert.equal(url,'http://127.0.0.1:7438/v1/pair/device');assert.deepEqual(JSON.parse(options.body),{code:'abc',name:'Browser companion'});return {status:200,text:async()=>JSON.stringify({token:'tok',deviceId:'d',tier:'manage'})};});
  assert.equal(paired.token,'tok');
});

// The desktop native host: every message type and field the extension sends must be
// accepted by the host's closed (deny_unknown_fields) NativeRequest enum.
function nativeRequestShapes(source=read('../../src-tauri/src/browser_bridge.rs')){
  const rust=source.replaceAll('\r\n','\n');
  const start=rust.indexOf('enum NativeRequest {'),end=rust.indexOf('\n}\n',start);
  assert.ok(start>=0 && end>start,'NativeRequest enum boundaries');
  const body=rust.slice(start,end);
  const shapes=new Map();
  const variants=[...body.matchAll(/(?:#\[serde\(rename = "(\w+)"\)\]\s*)?^    (\w+)(?: \{([^}]*)\}|,)/gm)];
  for(const [,rename,name,fields] of variants){
    const type=rename||name.toLowerCase(),keys=new Set();
    for(const field of (fields||'').matchAll(/(?:#\[serde\(([^)]*)\)\]\s*)?(\w+):/g)){
      const renamed=/rename = "(\w+)"/.exec(field[1]||'');keys.add(renamed?renamed[1]:field[2]);
    }
    shapes.set(type,keys);
  }
  return shapes;
}
const SENT={
  import:['requestId','snapshot','preview'],
  importAlbumCollection:['requestId','sourceUrl','title','albumUrls','preview'],
  listTargetCollections:[],
  appendTrackToCollection:['collectionId','targetUrl','snapshot'],
  openSpotifyLink:['url'],
  applyImportPreview:['previewId'],
  heartbeat:['providerProtocolVersion','providerCapabilities','managedSessionId'],
  poll:['providerProtocolVersion','providerCapabilities','managedSessionId'],
  status:['requestId','state','message'],
  providerResult:['requestId','operationId','ok','result','error','managedSessionId'],
  youtubeSessionHandoff:['requestId','pairingCode','session'],
};
test('native-host messages sent by background.js match the desktop host protocol',()=>{
  const shapes=nativeRequestShapes();
  const windows=read('../../src-tauri/src/browser_bridge.rs').replace(/\r?\n/g,'\r\n');
  assert.deepEqual(nativeRequestShapes(windows),shapes);
  assert.deepEqual([...shapes.keys()].sort(),Object.keys(SENT).sort(),'NativeRequest variants changed');
  const background=read('../background.js');
  const sentTypes=new Set([...background.matchAll(/native\(\{type:'(\w+)'/g)].map(match=>match[1]));
  for(const type of sentTypes)assert.ok(shapes.has(type),`background.js sends ${type}, unknown to the native host`);
  for(const [type,fields] of Object.entries(SENT)){
    for(const field of fields)assert.ok(shapes.get(type).has(field),`${type}.${field} is not accepted by the native host`);
    const call=new RegExp(`native\\(\\{type:'${type}'([^\\n]*)`).exec(background)?.[1]??'';
    for(const field of fields.filter(field=>!['providerProtocolVersion','providerCapabilities','managedSessionId','ok','result','error','operationId'].includes(field)))
      if(call)assert.ok(call.includes(field),`${type} call no longer sends ${field}`);
  }
});

test('the desktop path uses no daemon tools; only the app-link transport calls /v1/call',()=>{
  for(const file of ['../background.js','../popup.js','../content.js','../provider-operations.js','../spotify-auth.js'])
    assert.doesNotMatch(read(file),/\/v1\/call|\/automation\/call/,file);
  assert.match(read('../daemon-transport.js'),/\/v1\/call/);
});

test('both manifests keep host access for the loopback app link and mark Android support',()=>{
  for(const file of ['../manifest.json','../manifest.chromium.json'])
    assert.ok(JSON.parse(read(file)).optional_host_permissions.includes('http://127.0.0.1/*'),file);
  const firefox=JSON.parse(read('../manifest.json'));
  assert.ok(firefox.browser_specific_settings.gecko_android?.strict_min_version);
  assert.ok(firefox.background.scripts.includes('daemon-transport.js'));
  for(const script of ['../../scripts/build_browser_extension.py','../../scripts/package_managed_provider_extension.mjs'])
    assert.match(read(script),/daemon-transport\.js/,script);
});

test('one source tree builds both packages: every script background.js loads ships in Firefox and Chromium',()=>{
  const background=read('../background.js');
  const loaded=[...background.matchAll(/importScripts\('([\w.-]+)'\)/g)].map(match=>match[1]);
  assert.ok(loaded.includes('daemon-transport.js'));
  const firefox=JSON.parse(read('../manifest.json'));
  const chromium=JSON.parse(read('../manifest.chromium.json'));
  assert.deepEqual(firefox.background.scripts.filter(name=>name!=='background.js'),loaded.filter(name=>name!=='provider-operations.js'&&name!=='daemon-transport.js').concat('daemon-transport.js').sort((a,b)=>firefox.background.scripts.indexOf(a)-firefox.background.scripts.indexOf(b)));
  assert.equal(chromium.background.service_worker,'background.js');
  for(const key of ['permissions','optional_host_permissions','action','content_security_policy'])
    if(key!=='content_security_policy')assert.deepEqual(chromium[key],firefox[key],`${key} differs between the two manifests`);
  // Build the Chromium package from the same sources and check every loaded script is in it.
  execFileSync('python3',['scripts/build_browser_extension.py'],{stdio:'ignore'});
  for(const name of [...loaded,'background.js','content.js','parsers.js','popup.js','popup.html'])
    assert.ok(existsSync(new URL(`../../.cache/browser-companion-chromium/${name}`,import.meta.url)),`${name} missing from the Chromium package`);
  assert.equal(readFileSync(new URL('../../.cache/browser-companion-chromium/daemon-transport.js',import.meta.url),'utf8'),transportSource);
});
