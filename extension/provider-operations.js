// Shared classic-script Spotify read executor. It runs in the extension page world
// and in the opt-in Node worker; transport policy is injected by the caller.
(() => {
// Fixed fallbacks pinned from Spotify's public desktop client bundle
// web-player.6b816267.js (SHA-256 1b9dcc42aeb9c4a7abfc673da946478b100d9fb62acb8bf7f27aa63ef8769602)
// and artist chunk xpui-routes-artist.8dd6925c.js (SHA-256
// b77a08cc02e87cb2cc0f6c8f7e2e613c5e0aa714d328963bef84dd2d81fc842b), fetched 2026-10-15.
// These private hashes rotate; update only from a newly inspected, pinned public client bundle.
// Profile category source: Spotify xpui-routes-search.1472683a.js, SHA-256
// 98ce79a5bd316ed6022dcb28806a1f14acd5ae78cd258288d02791414e1790e4.
const SPOTIFY_PINNED_READ_HASHES=Object.freeze({
  searchUsers:'8f358dd82e62f61dd4ceaa9f8cd0889e644c9b707f1b724fbfb356a757cb7e5a',
  queryArtistMinimal:'53d3f76582c49ad0a05dc685955f20dc2a5f2209b192e5446e5e4e623ce23a48',
  queryArtistDiscographyAll:'5e07d323febb57b4a56a42abbf781490e58764aa45feb6e3dc0591564fc56599',
  getListsContents:'130589ef0ac5ffc096b08ab11c031292812f91620665af1a339112ca3016c5c1',
  getAlbum:'11c9cad9cb24c4f9e25ef9456f68621cfd6006a90f679e729c1d2f2fd70dfe16',
  // Spotify public WebPlayer bundle web-player.421304b0.js, fetched 2026-11-04, SHA-256 96d2b17df1644c9f93f26385294803e1ef1d8ef987dbb587541ef7278ef40d84.
  queryNpvArtist:'e1ae46a21911a3075c1aa29bf09a6c60f9a45b6a2b1132429f10ad06c299b5d7',
});
async function runSpotifyProviderOperation(provider,operation,args,hashes,runtime={}){
  const fail=(code,message)=>{throw Object.assign(new Error(message),{code});};
  const fetchBounded=async(url,options={})=>{const controller=new AbortController(),timeout=setTimeout(()=>controller.abort(),15000);try{const {responseType,...fetchOptions}=options,isProfileDiagnostic=responseType==='profile-diagnostic',response=await (runtime.fetchImpl||fetch)(url,{...fetchOptions,signal:controller.signal},isProfileDiagnostic?{profileDiagnostic:true}:undefined);if(responseType==='arraybuffer'||isProfileDiagnostic){const contentType=response.headers?.get?.('content-type')||'',empty=()=>new ArrayBuffer(0);if(isProfileDiagnostic&&[401,403,429].includes(response.status))return {ok:response.ok,status:response.status,contentType,bodyTooLarge:false,arrayBuffer:empty};let bodyTooLarge=response.headers?.get?.('x-burrata-profile-oversize')==='1';const reader=response.body?.getReader();let bytes;if(bodyTooLarge){bytes=new Uint8Array();}else if(reader){const chunks=[];let size=0;while(true){const {done,value}=await reader.read();if(done)break;size+=value.byteLength;if(size>2*1024*1024){await reader.cancel();if(!isProfileDiagnostic)fail('PROVIDER_CHANGED','Spotify profile response exceeded the safe size limit.');bodyTooLarge=true;break;}chunks.push(value);}if(bodyTooLarge)bytes=new Uint8Array();else{bytes=new Uint8Array(size);let position=0;for(const chunk of chunks){bytes.set(chunk,position);position+=chunk.byteLength;}}}else{bytes=new Uint8Array(await response.arrayBuffer());if(bytes.byteLength>2*1024*1024){if(!isProfileDiagnostic)fail('PROVIDER_CHANGED','Spotify profile response exceeded the safe size limit.');bodyTooLarge=true;bytes=new Uint8Array();}}return {ok:response.ok,status:response.status,contentType,bodyTooLarge,arrayBuffer:async()=>bytes.buffer};}const body=await response.text();if(new TextEncoder().encode(body).length>2*1024*1024)fail('PROVIDER_CHANGED','Spotify response exceeded the safe size limit.');return {ok:response.ok,status:response.status,text:async()=>body,json:async()=>JSON.parse(body)};}catch(error){if(controller.signal.aborted||error?.name==='AbortError')fail('REQUEST_TIMEOUT','Provider request timed out. Try again shortly.');throw error;}finally{clearTimeout(timeout);}};
  const json=async(response)=>{let body={};try{body=await response.json();}catch{}const bodyText=JSON.stringify(body),providerErrors=[body?.error?.message,body?.error_description,body?.message&&(['ERROR','FAILED','UNAVAILABLE'].includes(String(body?.status||'').toUpperCase())?body.message:null),...(Array.isArray(body?.errors)?body.errors.map(error=>error?.message):[])].filter(Boolean).join(' ');if(/captcha|verification|challenge/i.test(providerErrors))fail('VERIFICATION_REQUIRED','Complete the provider verification in the browser, then retry.');if(response.status===401||response.status===403)fail('SIGN_IN_REQUIRED','Sign in to this provider in the browser, then retry.');if(response.status===429)fail('RATE_LIMITED','The provider is rate limiting requests. Try again shortly.');if(response.status===412||bodyText.includes('PersistedQueryNotFound'))fail('HASH_EXPIRED','Spotify rejected the cached GraphQL hash.');if(!response.ok)fail('PROVIDER_CHANGED',`Provider request failed (${response.status}).`);return body;};
  const first=(...values)=>values.find(value=>value!==undefined&&value!==null&&value!=='');
  const images=(value)=>{if(!value)return null;if(Array.isArray(value)){for(const item of value){const found=images(item);if(found)return found;}return null;}if(typeof value==='object'){if(typeof value.url==='string')return value.url;for(const key of ['sources','items','images','coverArt','avatar','image','thumbnail','thumbnailViewModel','collectionThumbnailViewModel','primaryThumbnail','contentPreviewImageViewModel']){const found=images(value[key]);if(found)return found;}}return null;};
  const cursor=(n)=>String(Math.max(0,Number(n)||0));
  const profilePlaylistId=data=>{const uri=first(data.uri,data._uri);if(typeof uri!=='string')return null;const parts=uri.split(':');if(parts[0]!=='spotify')return null;const id=parts.length===3&&parts[1]==='playlist'?parts[2]:parts.length===5&&parts[1]==='user'&&parts[3]==='playlist'&&parts[2]&&!/[\s\u0000-\u001f\u007f/\\?#]/u.test(parts[2])?parts[4]:null;return id&&/^[A-Za-z0-9]{22}$/.test(id)?id:null;};
  const decodeSpotifyProfilePlaylistPage=bytes=>{
    const isArrayBuffer=Object.prototype.toString.call(bytes)==='[object ArrayBuffer]';if(!isArrayBuffer&&!ArrayBuffer.isView(bytes))fail('PROVIDER_CHANGED','Spotify profile playlist response was not recognized.');
    const data=isArrayBuffer?new Uint8Array(bytes):new Uint8Array(bytes.buffer,bytes.byteOffset,bytes.byteLength);if(data.byteLength>2*1024*1024)fail('PROVIDER_CHANGED','Spotify profile response exceeded the safe size limit.');
    const textDecoder=new TextDecoder('utf-8',{fatal:true});let offset=0;
    const varint=()=>{let value=0n;for(let i=0;i<10;i++){if(offset>=data.length)throw new Error('truncated');const byte=data[offset++];value|=BigInt(byte&127)<<BigInt(i*7);if(!(byte&128)){if(i===9&&byte>1)throw new Error('overflow');return value;}}throw new Error('overflow');};
    const lengthBytes=()=>{const length=varint();if(length>2097152n||length>BigInt(data.length-offset))throw new Error('length');const end=offset+Number(length),slice=data.subarray(offset,end);offset=end;return slice;};
    const string=maximum=>{const raw=lengthBytes();if(raw.length>maximum)throw new Error('string-size');return textDecoder.decode(raw);};
    const scalar=()=>{const value=varint();if(value>2147483647n)throw new Error('integer');return Number(value);};
    const skip=(wire,field,depth=0)=>{if(field<1||field>536870911)throw new Error('field');if(depth>16)throw new Error('group-depth');if(wire===0){varint();return;}if(wire===1){if(offset+8>data.length)throw new Error('fixed64');offset+=8;return;}if(wire===2){lengthBytes();return;}if(wire===5){if(offset+4>data.length)throw new Error('fixed32');offset+=4;return;}if(wire===3){while(offset<data.length){const tag=varint();if(tag===0n)throw new Error('tag');const fieldValue=tag>>3n;if(fieldValue<1n||fieldValue>536870911n)throw new Error('field');const childField=Number(fieldValue),childWire=Number(tag&7n);if(childWire===4){if(childField!==field)throw new Error('group-end');return;}skip(childWire,childField,depth+1);}throw new Error('group-truncated');}if(wire===4)throw new Error('unexpected-end-group');throw new Error('wire');};
    const parsePlaylist=raw=>{const end=raw.length;let pos=0,uri='',name='',imageUrl='',ownerName='',ownerUri='',followersCount=0,isFollowing=false;const nestedData=raw;const read=()=>{let value=0n;for(let i=0;i<10;i++){if(pos>=end)throw new Error('truncated');const byte=nestedData[pos++];value|=BigInt(byte&127)<<BigInt(i*7);if(!(byte&128)){if(i===9&&byte>1)throw new Error('overflow');return value;}}throw new Error('overflow');};const bytes=()=>{const length=read();if(length>2097152n||length>BigInt(end-pos))throw new Error('length');const n=Number(length),part=nestedData.subarray(pos,pos+n);pos+=n;return part;};const str=max=>{const part=bytes();if(part.length>max)throw new Error('string-size');return textDecoder.decode(part);};const int=()=>{const n=read();if(n>2147483647n)throw new Error('integer');return Number(n);};const skipNested=(wire,field,depth=0)=>{if(field<1||field>536870911)throw new Error('field');if(depth>16)throw new Error('group-depth');if(wire===0){read();return;}if(wire===1){if(pos+8>end)throw new Error('fixed64');pos+=8;return;}if(wire===2){bytes();return;}if(wire===5){if(pos+4>end)throw new Error('fixed32');pos+=4;return;}if(wire===3){while(pos<end){const tag=read();if(!tag)throw new Error('tag');const fieldValue=tag>>3n;if(fieldValue<1n||fieldValue>536870911n)throw new Error('field');const f=Number(fieldValue),w=Number(tag&7n);if(w===4){if(f!==field)throw new Error('group-end');return;}skipNested(w,f,depth+1);}throw new Error('group-truncated');}if(wire===4)throw new Error('unexpected-end-group');throw new Error('wire');};while(pos<end){const tag=read();if(!tag)throw new Error('tag');const field=Number(tag>>3n),wire=Number(tag&7n);if(field<1||field>536870911)throw new Error('field');if([1,2,3,5,6].includes(field)){if(wire!==2)throw new Error('wire-type');const value=str(field===3?8192:4096);if(field===1)uri=value;else if(field===2)name=value;else if(field===3)imageUrl=value;else if(field===5)ownerName=value;else ownerUri=value;}else if(field===4||field===7){if(wire!==0)throw new Error('wire-type');const value=int();if(field===4)followersCount=value;else isFollowing=value!==0;}else skipNested(wire,field);}return {uri,name,imageUrl,ownerName,ownerUri,followersCount,isFollowing};};
    try{let total=0,publicPlaylists=[];while(offset<data.length){const tag=varint();if(tag===0n)throw new Error('tag');const field=Number(tag>>3n),wire=Number(tag&7n);if(field<1||field>536870911)throw new Error('field');if(field===1){if(wire!==2||publicPlaylists.length>=200)throw new Error('playlist-count');publicPlaylists.push(parsePlaylist(lengthBytes()));}else if(field===2){if(wire!==0)throw new Error('wire-type');total=scalar();}else skip(wire,field);}return {publicPlaylists,totalPublicPlaylistsCount:total};}catch{fail('PROVIDER_CHANGED','Spotify profile playlist response was not recognized.');}
  };
  // The pinned WebPlayer bundle also exposes a full profile message with
  // publicPlaylists at field 8 and totalPublicPlaylistsCount at field 9.
  // Reframe only those known fields into the already-validated paged-message
  // envelope (playlist field 1, total field 2), then reuse its bounded row
  // decoder. No provider IDs escape this diagnostic mode.
  const decodeSpotifyProfileSummary=(bytes,playlistLimit)=>{
    const input=bytes instanceof Uint8Array?bytes:new Uint8Array(bytes);
    if(input.byteLength>2*1024*1024)fail('PROVIDER_CHANGED','Spotify profile response exceeded the safe size limit.');
    const out=[],encodeVarint=value=>{let n=BigInt(value),parts=[];while(n>127n){parts.push(Number(n&127n)|128);n>>=7n;}parts.push(Number(n));return parts;};
    let at=0,rows=0;
    const readVarint=()=>{let value=0n;for(let i=0;i<10;i++){if(at>=input.length)throw new Error('truncated');const byte=input[at++];value|=BigInt(byte&127)<<BigInt(7*i);if(!(byte&128)){if(i===9&&byte>1)throw new Error('overflow');return value;}}throw new Error('overflow');};
    const skip=(wire,field,depth=0)=>{if(field<1||field>536870911||depth>16)throw new Error('field');if(wire===0){readVarint();return;}if(wire===1){if(at+8>input.length)throw new Error('fixed64');at+=8;return;}if(wire===2){const length=readVarint();if(length>2097152n||length>BigInt(input.length-at))throw new Error('length');at+=Number(length);return;}if(wire===5){if(at+4>input.length)throw new Error('fixed32');at+=4;return;}if(wire===3){while(at<input.length){const tag=readVarint();if(tag===0n)throw new Error('tag');const child=Number(tag>>3n),childWire=Number(tag&7n);if(child<1||child>536870911)throw new Error('field');if(childWire===4){if(child!==field)throw new Error('group-end');return;}skip(childWire,child,depth+1);}throw new Error('group-truncated');}throw new Error('wire');};
    try{while(at<input.length){const tag=readVarint();if(tag===0n)throw new Error('tag');const field=Number(tag>>3n),wire=Number(tag&7n);if(field<1||field>536870911)throw new Error('field');if(field===8){if(wire!==2||rows>=playlistLimit)throw new Error('playlist-count');const length=readVarint();if(length>2097152n||length>BigInt(input.length-at))throw new Error('length');const start=at;at+=Number(length);out.push(...encodeVarint(10),...encodeVarint(length));for(let i=start;i<at;i++)out.push(input[i]);rows++;}else if(field===9){if(wire!==0)throw new Error('wire-type');const start=at;const total=readVarint();if(total>2147483647n)throw new Error('integer');out.push(...encodeVarint(16),...input.subarray(start,at));}else skip(wire,field);}
      return decodeSpotifyProfilePlaylistPage(new Uint8Array(out));
    }catch{fail('PROVIDER_CHANGED','Spotify profile summary response was not recognized.');}
  };
  const profileContentTypeClass=value=>{const type=String(value||'').split(';',1)[0].trim().toLowerCase();if(!type)return 'missing';if(type==='application/x-protobuf'||type==='application/protobuf'||/^application\/[^/]+\+protobuf$/.test(type))return 'protobuf';if(type==='application/json'||type.endsWith('+json'))return 'json';if(type.startsWith('text/'))return 'text';return 'other';};
  const profileTopLevelFields=bytes=>{const data=bytes instanceof Uint8Array?bytes:new Uint8Array(bytes),counts=new Map();let at=0,seen=0;const varint=()=>{let value=0n;for(let i=0;i<10;i++){if(at>=data.length)throw new Error('truncated');const byte=data[at++];value|=BigInt(byte&127)<<BigInt(i*7);if(!(byte&128)){if(i===9&&byte>1)throw new Error('overflow');return value;}}throw new Error('overflow');};const skip=(wire,field,depth=0)=>{if(depth>16||field<1||field>536870911)throw new Error('field');if(wire===0){varint();return;}if(wire===1){if(at+8>data.length)throw new Error('length');at+=8;return;}if(wire===2){const length=varint();if(length>BigInt(data.length-at))throw new Error('length');at+=Number(length);return;}if(wire===5){if(at+4>data.length)throw new Error('length');at+=4;return;}if(wire===3){while(at<data.length){const tag=varint(),childField=Number(tag>>3n),childWire=Number(tag&7n);if(tag===0n||childField<1||childField>536870911)throw new Error('field');if(childWire===4){if(childField!==field)throw new Error('group');return;}skip(childWire,childField,depth+1);}throw new Error('group');}throw new Error('wire');};try{while(at<data.length&&seen<10000){const tag=varint(),fieldValue=tag>>3n,wire=Number(tag&7n);if(tag===0n||fieldValue<1n||fieldValue>536870911n||wire===4||wire===6||wire===7)throw new Error('tag');const field=Number(fieldValue),key=`${field}:${wire}`;seen++;if(counts.has(key))counts.set(key,Math.min(10000,counts.get(key)+1));else if(counts.size<24)counts.set(key,1);skip(wire,field);}return [...counts].map(([key,count])=>{const [field,wire]=key.split(':').map(Number);return {field,wire,count};});}catch{return [...counts].map(([key,count])=>{const [field,wire]=key.split(':').map(Number);return {field,wire,count};});}};
  const profileResponseHasEnvelope=(contentType,bytes,topFields=profileTopLevelFields(bytes))=>{const type=String(contentType||'').split(';',1)[0].trim().toLowerCase(),kind=profileContentTypeClass(contentType);if(kind==='json'||kind==='text')return false;if(bytes.byteLength===0)return kind==='protobuf'||type==='application/octet-stream';return topFields.some(item=>(item.field===1&&item.wire===2)||(item.field===2&&item.wire===0));};
  const sha256=async value=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(value))),byte=>byte.toString(16).padStart(2,'0')).join('');
  const spotifyDurationSeconds=data=>{const scalar=value=>(typeof value==='number'||typeof value==='string')?Number(value):NaN;const milliseconds=[data.duration?.totalMilliseconds,data.trackDuration?.totalMilliseconds,data.duration?.milliseconds,data.trackDuration?.milliseconds,data.durationMs,data.duration_ms].map(scalar).find(value=>Number.isFinite(value)&&value>0&&value<=86400000);if(milliseconds!==undefined)return milliseconds/1000;const seconds=[data.durationSeconds,data.trackDurationSeconds,data.duration?.totalSeconds,data.trackDuration?.totalSeconds,data.duration?.seconds,data.trackDuration?.seconds,typeof data.duration==='number'?data.duration:null,typeof data.trackDuration==='number'?data.trackDuration:null].map(scalar).find(value=>Number.isFinite(value)&&value>0&&value<=86400);return seconds===undefined?null:seconds;};
  const catalogCount=value=>{if(typeof value==='number')return Number.isSafeInteger(value)&&value>=0?value:null;if(typeof value!=='string')return null;const text=value.trim();if(!/^(?:\d+|\d{1,3}(?:,\d{3})+)$/.test(text))return null;const number=Number(text.replace(/,/g,''));return Number.isSafeInteger(number)&&number>=0?number:null;};
  const reportedPlays=data=>catalogCount(first(data.playcount,data.playCount,data.plays));
  const spotifyRecordingContext=(data,album=data.albumOfTrack||data.album||{})=>{const ids=[];for(const value of [album.uri,album._uri]){if(value!==undefined&&value!==null){if(typeof value!=='string')fail('PROVIDER_CHANGED','Spotify album identity was not recognized.');const match=value.match(/^spotify:album:([A-Za-z0-9]{22})$/);if(!match)fail('PROVIDER_CHANGED','Spotify album identity was not recognized.');ids.push(match[1]);}}if(album.id!==undefined&&album.id!==null){if(typeof album.id!=='string'||!/^[A-Za-z0-9]{22}$/.test(album.id))fail('PROVIDER_CHANGED','Spotify album identity was not recognized.');ids.push(album.id);}if(ids.some(id=>id!==ids[0]))fail('PROVIDER_CHANGED','Spotify returned conflicting album identities.');const context={};if(ids.length){context.albumId=ids[0];context.albumUri=`spotify:album:${ids[0]}`;}const ordinal=(value,apiValue)=>{if(value!==undefined&&value!==null&&apiValue!==undefined&&apiValue!==null&&value!==apiValue)fail('PROVIDER_CHANGED','Spotify returned conflicting recording positions.');value=value??apiValue;return typeof value==='number'&&Number.isSafeInteger(value)&&value>=1&&value<=10000?value:null;};const trackNumber=ordinal(data.trackNumber,data.track_number),discNumber=ordinal(data.discNumber,data.disc_number);if(trackNumber!==null)context.trackNumber=trackNumber;if(discNumber!==null)context.discNumber=discNumber;const isrc=data.external_ids?.isrc??data.externalIds?.isrc??data.isrc;if(typeof isrc==='string'&&/^[A-Za-z0-9]{12}$/.test(isrc))context.isrc=isrc.toUpperCase();const releaseDate=album.release_date??album.releaseDate??album.date?.isoString;if(typeof releaseDate==='string'&&/^(?:\d{4}|\d{4}-\d{2}-\d{2})$/.test(releaseDate))context.releaseDate=releaseDate;return Object.keys(context).length?context:null;};
  // Validate provider identities before replacing them with a canonical URL.
  // Both the item wrapper and the track may carry URI aliases.
  const spotifyTrackId=(data,wrapper)=>{
    if(!data||typeof data!=='object'||Array.isArray(data)||data.isLocal===true||data.is_local===true||data.available===false)return null;
    let id=data.id??null;
    if(id!==null&&(typeof id!=='string'||!/^[A-Za-z0-9]{22}$/.test(id)))return null;
    for(const uri of [data.uri,data._uri,wrapper?.uri,wrapper?._uri]){
      if(uri==null)continue;
      const item=typeof uri==='string'?uri.match(/^spotify:track:([A-Za-z0-9]{22})$/)?.[1]:null;
      if(!item||(id!==null&&id!==item))return null;
      id=item;
    }
    return id;
  };
  const spotifyTrack=(data,uid,wrapper)=>{
    const id=spotifyTrackId(data,wrapper);
    if(!id||(Object.hasOwn(data,'__typename')&&data.__typename!=='Track')
      ||(Object.hasOwn(data,'type')&&data.type!=='track'))return null;
    const artists=[data.artists?.items,data.artists,data.identityTrait?.contributors?.items].find(value=>Array.isArray(value)&&value.length)||[];const artistName=item=>first(item.profile?.name,item.name,item.artist?.profile?.name,item.artist?.name);const artistEntries=artists.map(item=>{const identity=first(item.uri,item._uri,item.artist?.uri,item.artist?._uri,item.id,item.artist?.id),matched=typeof identity==='string'?identity.match(/^spotify:artist:([A-Za-z0-9]{22})$/):null,artistId=matched?.[1]||(typeof identity==='string'&&/^[A-Za-z0-9]{22}$/.test(identity)?identity:null);return {id:artistId,name:artistName(item)};}).filter(item=>typeof item.name==='string'&&item.name.trim());const artistRefs=artistEntries.filter(item=>item.id).map(item=>({provider:'spotify',id:item.id,name:item.name.trim()}));const album=data.albumOfTrack||data.album||{};const track={entryId:uid||null,trackId:id,title:first(data.name,data.title)||'',artist:artistEntries.map(x=>x.name.trim()).join(', '),artistRefs,artistCount:artistEntries.length,album:first(album.name,album.title)||'',durationSeconds:spotifyDurationSeconds(data),url:`https://open.spotify.com/track/${id}`,artworkUrl:images(album.coverArt||album.images)||null,available:true};const recordingContext=spotifyRecordingContext(data,album);if(recordingContext)track.recordingContext=recordingContext;const plays=reportedPlays(data);if(plays!==null)track.plays=plays;return track;};
  const spotifyPlaylist=(data,owner,selfId)=>{const uri=first(data.uri,data._uri);if(typeof uri==='string'&&/:collection(?::|$)/.test(uri))return null;const id=first(data.id,data.uri?.split(':').pop(),data._uri?.split(':').pop());if(!id)return null;const ownerData=owner||data.ownerV2?.data||data.owner||{};const ownerId=first(ownerData.id,ownerData.uri?.split(':').pop())||null;const attributes=data.attributes,attributeItems=Array.isArray(attributes)?attributes:Array.isArray(attributes?.items)?attributes.items:[],attributeValue=names=>first(...names.map(name=>attributes?.[name]),attributeItems.find(item=>names.includes(String(item?.key||item?.name||item?.label||'').toLowerCase()))?.value);const countCandidates=[data.content?.totalCount,data.tracks?.total,data.tracks?.totalCount,data.totalCount,data.trackCount,data.totalTracks,data.attributes?.totalCount,data.attributes?.trackCount,data.attributes?.totalTracks,data.playlistAttributes?.totalCount,data.playlistAttributes?.trackCount,attributeValue(['total','totalcount','trackcount','totaltracks'])];const total=countCandidates.filter(value=>value!==null&&value!==undefined&&value!=='').map(Number).find(value=>value>=0&&Number.isFinite(value));const rawVisibility=String(first(data.visibility,data.attributes?.visibility,attributeValue(['visibility']))||'').toLowerCase(),rawPublic=first(data.public,data.isPublic,data.attributes?.public,attributeValue(['public','ispublic'])),visibility=['public','private','unlisted'].includes(rawVisibility)?rawVisibility:rawPublic===true?'public':null;return {id,provider:'spotify',title:first(data.name,data.title)||'Untitled playlist',url:`https://open.spotify.com/playlist/${id}`,ownerId,ownerUrl:ownerId?`https://open.spotify.com/user/${encodeURIComponent(ownerId)}`:null,ownerName:first(ownerData.name,ownerData.displayName)||null,artworkUrl:images(data.images||data.coverArt)||null,total:total??null,visibility,isPublic:typeof rawPublic==='boolean'?rawPublic:null,canEdit:!!data.canEdit||!!(selfId&&ownerId===selfId)};};
  const spotifyArtist=data=>{const id=first(data.uri?.split(':').pop(),data._uri?.split(':').pop(),data.id);if(!id)return null;const title=first(data.profile?.name,data.name)||'',followerValue=first(data.followers?.total,data.stats?.followers?.total,data.stats?.followers),followers=followerValue===undefined?null:Number(followerValue);return {id,kind:'artist',title,subtitle:'Artist',url:`https://open.spotify.com/artist/${id}`,artworkUrl:images(data.visuals?.avatarImage||data.avatar||data.images)||null,data:{provider:'spotify',artistId:id,name:title,uri:`spotify:artist:${id}`,genres:data.genres||[],popularity:Number.isFinite(data.popularity)?data.popularity:null,followers:Number.isFinite(followers)&&followers>=0?followers:null}};};
  const spotifyAlbum=data=>{const id=first(data.uri?.split(':').pop(),data._uri?.split(':').pop(),data.id);if(!id)return null;const sourceArtists=Array.isArray(data.artists)?data.artists:(data.artists?.items||[]),artists=sourceArtists.map(x=>x.profile?.name||x.name).filter(Boolean);const title=data.name||'',totalTracksValue=first(data.total_tracks,data.tracksV2?.totalCount,data.tracks?.total,data.tracks?.totalCount),totalTracks=totalTracksValue===undefined?null:Number(totalTracksValue),albumData={provider:'spotify',albumId:id,name:title,artists,releaseDate:data.release_date||data.date?.isoString||null,releaseYear:data.release_date?.slice?.(0,4)||data.date?.year||null,totalTracks:Number.isSafeInteger(totalTracks)&&totalTracks>=0?totalTracks:null,albumType:data.album_type||data.type||null,uri:`spotify:album:${id}`},plays=reportedPlays(data);if(plays!==null)albumData.plays=plays;
    const label = typeof data.label === 'string' ? data.label : data.label?.name;
    if (typeof label === 'string' && label.trim() && label.length <= 256) albumData.label = label.trim();
    const productCodes = [data.external_ids?.upc, data.external_ids?.ean, data.externalIds?.upc, data.externalIds?.ean]
      .filter(value => typeof value === 'string' && /^(?:\d{8}|\d{12,14})$/.test(value));
    if (productCodes.length) albumData.productCodes = [...new Set(productCodes)];
    return {id,kind:'album',title,subtitle:artists.join(', '),url:`https://open.spotify.com/album/${id}`,artworkUrl:images(data.coverArt||data.images)||null,data:albumData};
  };
  const spotifyAccount=async(auth,hashSet)=>{const body=await gql('profileAttributes',{},auth,hashSet);const profile=body.data?.me?.profile;const accountId=profile?.uri?.split(':').pop();if(!accountId)fail('SIGN_IN_REQUIRED','Spotify did not return a signed-in profile.');return {accountId,displayName:profile.name||accountId};};
  const artistListResponseShape=(body,listUri,offset,limit)=>{
    const lists=body?.data?.lists,list=Array.isArray(lists)?lists[0]:null,page=list?.items,rows=Array.isArray(page?.items)?page.items:[];
    const count={entityWrapper:0,entityData:0,trackType:0,validTrackUri:0,matchingDataUri:0,identity:0,validName:0,contributorsArray:0,validContributors:0};
    const total=page?.totalCount==null?null:Number(page.totalCount);
    let firstFailedGuard=Array.isArray(body?.errors)&&body.errors.length?'graphql_errors':!Array.isArray(lists)||lists.length!==1||list?.__typename!=='List'||Object.prototype.hasOwnProperty.call(list,'uri')&&list.uri!==listUri?'list_identity':!page||!Array.isArray(page.items)||rows.length>limit?'page_items':total!==null&&(!Number.isSafeInteger(total)||total<0||total>100000)?'total':total!==null&&offset+rows.length>total?'page_overflow':'none';
    for(const row of rows.slice(0,10000)){
      const wrapper=row?.entity,data=wrapper?.data,uri=wrapper?._uri,id=typeof uri==='string'?uri.match(/^spotify:track:([A-Za-z0-9]{22})$/)?.[1]:null;
      const checks={entityWrapper:wrapper?.__typename==='EntityResponseWrapper',entityData:data?.__typename==='Entity',trackType:data?.entityTypeTrait?.__typename==='EntityTypeTrait'&&data.entityTypeTrait.type==='ENTITY_TYPE_TRACK',validTrackUri:Boolean(id),matchingDataUri:Boolean(id)&&(data?.uri==null||data.uri===uri),identity:data?.identityTrait?.__typename==='IdentityTrait',validName:typeof data?.identityTrait?.name==='string'&&Boolean(data.identityTrait.name.trim()),contributorsArray:Array.isArray(data?.identityTrait?.contributors?.items)};
      const credits=data?.identityTrait?.contributors?.items;
      checks.validContributors=Array.isArray(credits)&&credits.every(credit=>credit&&typeof credit.name==='string'&&(credit.uri==null||/^spotify:artist:[A-Za-z0-9]{22}$/.test(credit.uri)));
      for(const [key,passed]of Object.entries(checks))if(passed)count[key]++;
      if(firstFailedGuard==='none'){
        if(!checks.entityWrapper||!checks.entityData||!checks.trackType||!checks.validTrackUri||!checks.matchingDataUri)firstFailedGuard='row_entity';
        else if(!checks.identity||!checks.validName||!checks.contributorsArray)firstFailedGuard='row_identity';
        else if(!checks.validContributors)firstFailedGuard='row_contributors';
      }
    }
    return {version:1,hasData:Boolean(body?.data&&typeof body.data==='object'),hasGraphqlErrors:Array.isArray(body?.errors)&&body.errors.length>0,listsArray:Array.isArray(lists),listCount:Array.isArray(lists)?Math.min(10000,lists.length):0,listKind:!list?'absent':list.__typename==='List'?'list':'other',listIdentityMatches:list?.uri===listUri,pageItemsArray:Array.isArray(page?.items),rowCount:Math.min(10000,rows.length),totalKind:!page||!Object.prototype.hasOwnProperty.call(page,'totalCount')?'missing':page.totalCount===null?'null':Number.isSafeInteger(total)&&total>=0&&total<=100000?'valid':'invalid',rows:count,firstFailedGuard,truncated:rows.length>10000};
  };
  const gql=async(name,variables,auth,hashSet,inspectErrors=false)=>{const entry=hashSet?.[name],pinned=SPOTIFY_PINNED_READ_HASHES[name],candidates=name==='queryNpvArtist'?[pinned]:[entry?.hash,entry?.previous_hash,entry?.previousHash,entry?.fallback,entry,pinned].filter((v,i,a)=>typeof v==='string'&&/^[a-f0-9]{64}$/i.test(v)&&a.indexOf(v)===i);if(!candidates.length)fail('UNSUPPORTED',`Spotify operation ${name} has no verified hash.`);for(const hash of candidates){const response=await fetchBounded('https://api-partner.spotify.com/pathfinder/v2/query',{method:'POST',credentials:'include',headers:{Authorization:`Bearer ${auth}`,'Content-Type':'application/json','app-platform':'WebPlayer'},body:JSON.stringify({operationName:name,variables,extensions:{persistedQuery:{version:1,sha256Hash:hash}}})});let body={};try{body=await response.json();}catch{}if(response.status===412||JSON.stringify(body).includes('PersistedQueryNotFound'))continue;if(!response.ok)await json(new Response(JSON.stringify(body),{status:response.status}));if(body.errors?.length){if(inspectErrors&&name==='getListsContents')return body;if(body.errors.some(e=>String(e.message).includes('PersistedQueryNotFound')))continue;fail('PROVIDER_CHANGED','Spotify returned an unsupported GraphQL response.');}return body;}fail('HASH_EXPIRED',`Spotify rejected all cached hashes for ${name}.`);};
  const spotifyCatalog=async(url,auth,notFoundCode='API_DENIED')=>{const response=await fetchBounded(url,{credentials:'include',headers:{Authorization:`Bearer ${auth}`,Accept:'application/json'}});let body={};try{body=await response.json();}catch{}if(response.status===401)fail('SIGN_IN_REQUIRED','Spotify rejected the signed-in browser session. Sign in to Spotify, then retry.');if(response.status===403)fail('API_DENIED','Spotify denied this catalog request. The endpoint may require an approved Spotify developer app or may be unavailable to this account.');if(response.status===429)fail('RATE_LIMITED','Spotify is rate limiting catalog requests. Try again shortly.');if(response.status===404)fail(notFoundCode,'Spotify does not expose this catalog item through the current API.');if(!response.ok)fail('PROVIDER_CHANGED',`Spotify catalog request failed (${response.status}).`);return body;};
  const spotifyToken=async()=>{if(typeof hashes?.cachedAccessToken==='string'&&hashes.cachedAccessToken)return hashes.cachedAccessToken;if(!hashes?.totp?.code||!Number.isInteger(hashes.totp.version))fail('PROVIDER_CHANGED','Spotify TOTP parameters are unavailable.');const query=new URLSearchParams({reason:'transport',productType:'web-player',totp:hashes.totp.code,totpServer:hashes.totp.code,totpVer:String(hashes.totp.version)});const response=await fetchBounded(`https://open.spotify.com/api/token?${query}`,{credentials:'include',headers:{Accept:'application/json'}});const body=await json(response);if(body.isAnonymous===true||!body.accessToken)fail('SIGN_IN_REQUIRED','Spotify returned an anonymous token. Sign in to Spotify in the browser, then retry.');return body.accessToken;};
  const verificationTitle=id=>id===undefined?'Burrata verification':typeof id==='string'&&/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id)?`Burrata verification ${id}`:null;
  const spotify=async()=>{const auth=await spotifyToken(),me=await spotifyAccount(auth,hashes);if(operation==='status')return me;
    if(operation==='verifyVerificationPlaylist'){
      const id=args.playlistId;
      if(Object.keys(args).length!==(args.verificationIntentId===undefined?2:3)||!verificationTitle(args.verificationIntentId)||Object.keys(args).some(key=>!['accountId','playlistId','verificationIntentId'].includes(key))||args.accountId!==me.accountId||typeof id!=='string'||!/^[A-Za-z0-9]{22}$/.test(id))fail('ACCOUNT_CHANGED','Verification requires the confirmed account and exact created playlist ID.');
      const raw=await spotifyCatalog(`https://api.spotify.com/v1/playlists/${id}`,auth);
      const page=raw.items??raw.tracks;
      if(raw.id!==id||raw.owner?.id!==me.accountId||raw.name!==verificationTitle(args.verificationIntentId)||raw.public!==false||raw.collaborative!==false||page?.total!==0||!Array.isArray(page?.items)||page.items.length!==0||page.next!==null)fail('PROVIDER_CHANGED','The created playlist could not be verified as owned, private, and empty. Do not retry creation.');
      return {accountId:me.accountId,playlist:{id,title:raw.name,ownerId:raw.owner.id,visibility:'private',canEdit:true},total:0,entries:[],nextCursor:null,complete:true};
    }
    // Bounded, explicitly authorized qualification fixture: no caller-supplied title or tracks.
    if(operation==='createVerificationPlaylist'){
      if(Object.keys(args).length!==(args.verificationIntentId===undefined?1:2)||!verificationTitle(args.verificationIntentId)||Object.keys(args).some(key=>!['accountId','verificationIntentId'].includes(key))||args.accountId!==me.accountId)fail('ACCOUNT_CHANGED','Confirm the same Spotify account before creating the verification playlist.');
      let created;
      try {
        runtime.onMutationDispatch?.();
        created=await json(await fetchBounded('https://api.spotify.com/v1/me/playlists',{method:'POST',credentials:'omit',redirect:'error',headers:{Authorization:`Bearer ${auth}`,'Content-Type':'application/json',Accept:'application/json'},body:JSON.stringify({name:verificationTitle(args.verificationIntentId),public:false,collaborative:false})}));
        if(!/^[A-Za-z0-9]{22}$/.test(created?.id||''))fail('MUTATION_OUTCOME_UNKNOWN','Playlist creation response could not be verified. Do not retry creation; inspect the provider library.');
      } catch(error){fail('MUTATION_OUTCOME_UNKNOWN','Playlist creation may have succeeded. Do not retry creation; inspect the provider library.');}
      return {accountId:me.accountId,playlistId:created.id,title:verificationTitle(args.verificationIntentId),status:'CREATED_REQUIRES_READBACK',url:`https://open.spotify.com/playlist/${created.id}`};
    }
    if(operation==='search'){
      const query=String(args.query||'').trim();if(!query)fail('UNSUPPORTED','Search query is empty.');
      const kind=['track','artist','album','playlist','profile'].includes(args.kind)?args.kind:'track';
      const limit=Math.min(50,Math.max(1,Number(args.limit)||20)),offset=Number(cursor(args.cursor));
      const body=kind==='profile'?await gql('searchUsers',{searchTerm:query,offset,limit,includeAudiobooks:true,includePreReleases:false,includeAlbumPreReleases:false,includeAuthors:false,includeEpisodeContentRatingsV2:false},auth,hashes):await gql('searchDesktop',{searchTerm:query,offset,limit,numberOfTopResults:5,includeAudiobooks:false,includeArtistHasConcertsField:false,includePreReleases:false,includeLocalConcertsField:false,includeAuthors:false},auth,hashes);
      const section=body.data?.searchV2;if(!section)fail('PROVIDER_CHANGED','Spotify search response was not recognized.');
      const key={track:'tracksV2',artist:'artists',album:'albumsV2',playlist:'playlists',profile:'profiles'}[kind];
      const resultSection=kind==='profile'?section.users:section[key];if(!resultSection||!Array.isArray(resultSection.items))fail('PROVIDER_CHANGED','Spotify search result section was not recognized.');const raw=resultSection.items;
      const items=raw.map(wrapper=>{
        const item=wrapper?.item||wrapper;
        if(!item||typeof item!=='object')return null;
        if(kind==='track'){
          const track=spotifyTrack(Object.hasOwn(item,'data')?item.data:item,null,item);
          return track?{id:track.trackId,kind,title:track.title,subtitle:track.artist,url:track.url,artworkUrl:track.artworkUrl,data:{...track,id:track.trackId,provider:'spotify'}}:null;
        }
        const data=item.data||item;
        if(kind==='artist')return spotifyArtist(data);
        if(kind==='album')return spotifyAlbum(data);
        if(kind==='playlist'){const playlist=spotifyPlaylist(data);return playlist?{id:playlist.id,kind,title:playlist.title,subtitle:playlist.ownerName||'',url:playlist.url,artworkUrl:playlist.artworkUrl,data:playlist}:null;}
        const profile=data.profile||data,trimmed=(...values)=>values.map(value=>typeof value==='string'?value.trim():value).find(value=>value!==undefined&&value!==null&&value!=='');let id=trimmed(data.id,data.uri?.split(':').pop(),data._uri?.split(':').pop(),item.id,item.uri?.split(':').pop(),item._uri?.split(':').pop(),profile.id,profile.uri?.split(':').pop(),profile._uri?.split(':').pop(),profile.username,data.username);if(typeof id==='string'&&id.startsWith('spotify:user:'))id=id.slice('spotify:user:'.length);if(!id)return null;const title=trimmed(profile.displayName,profile.name,data.displayName,data.name,data.username,id);return {id,kind:'profile',title,subtitle:'Profile',url:`https://open.spotify.com/user/${encodeURIComponent(id)}`,artworkUrl:images(profile.avatar||data.avatar)||null,data:{provider:'spotify',accountId:id,displayName:title}};
      }).filter(Boolean);
      const rawTotal=resultSection.totalCount;
      const total=rawTotal===null||rawTotal===undefined||rawTotal===''?null:Number(rawTotal);
      const hasMore=total===null?raw.length>=limit:offset+raw.length<total,paging=resultSection.pagingInfo;if(kind==='profile'&&paging&&Object.prototype.hasOwnProperty.call(paging,'nextOffset')){const next=paging.nextOffset;if(next!==null&&(!Number.isSafeInteger(next)||next<=offset))fail('PROVIDER_CHANGED','Spotify profile search returned an invalid continuation.');return {accountId:me.accountId,items,nextCursor:next===null?null:String(next),rawCount:raw.length,unrecognizedCount:raw.length-items.length};}
      return {accountId:me.accountId,items,nextCursor:raw.length>0&&hasMore?String(offset+raw.length):null,rawCount:raw.length,unrecognizedCount:raw.length-items.length,...(kind==='album'?{total:catalogCount(rawTotal)}:{})};
    }
    if(operation==='listPlaylists'){if(args.inspectProfileResponse===true){const inspectSummary=args.profileSummary===true,inspectOffset=args.offset===undefined?0:args.offset,inspectLimit=args.limit===undefined?30:args.limit,summaryLimit=args.playlistLimit===undefined?200:args.playlistLimit;if(!args.ownerId||!Number.isSafeInteger(inspectOffset)||inspectOffset<0||inspectOffset>10000000||!Number.isSafeInteger(inspectLimit)||inspectLimit<1||inspectLimit>30||(inspectSummary&&((args.offset!==undefined)||(args.limit!==undefined)||!Number.isSafeInteger(summaryLimit)||summaryLimit<1||summaryLimit>200))||(!inspectSummary&&args.playlistLimit!==undefined)||(args.cursor!==undefined&&args.cursor!==null))fail('UNSUPPORTED','Spotify profile inspection requires one bounded page or summary read without a cursor.');let owner=String(args.ownerId);if(/^https?:\/\//i.test(owner)){let parsed;try{parsed=new URL(owner);}catch{fail('UNSUPPORTED','Spotify playlist owner URL is invalid.');}if(parsed.protocol!=='https:'||parsed.hostname!=='open.spotify.com')fail('UNSUPPORTED','Only Spotify profile URLs are supported.');const match=parsed.pathname.replace(/\/+$/,'').replace(/\/playlists$/,'').match(/^\/user\/(.+)$/);if(!match)fail('UNSUPPORTED','Spotify owner URL must identify a user profile.');try{owner=decodeURIComponent(match[1]);}catch{fail('UNSUPPORTED','Spotify profile URL encoding is invalid.');}}if(owner.startsWith('spotify:user:'))owner=owner.slice('spotify:user:'.length);if(!owner||owner.length>180||/[\s\u0000-\u001f\u007f/\\?#]/u.test(owner))fail('UNSUPPORTED','Spotify user ID is invalid.');const url=inspectSummary?`https://spclient.wg.spotify.com/user-profile-view/v3/profile/${encodeURIComponent(owner)}?playlist_limit=${summaryLimit}&artist_limit=0&episode_limit=0&market=from_token`:`https://spclient.wg.spotify.com/user-profile-view/v3/profile/${encodeURIComponent(owner)}/playlists?offset=${inspectOffset}&limit=${inspectLimit}`,response=await fetchBounded(url,{responseType:'profile-diagnostic',credentials:'omit',redirect:'error',headers:{Authorization:`Bearer ${auth}`,Accept:'application/x-protobuf'}});if(response.status===401||response.status===403)fail('SIGN_IN_REQUIRED','Sign in to Spotify in the browser, then retry.');if(response.status===429)fail('RATE_LIMITED','Spotify is rate limiting profile requests. Try again shortly.');const bodyTooLarge=response.bodyTooLarge===true,bytes=bodyTooLarge?new Uint8Array():new Uint8Array(await response.arrayBuffer()),contentTypeClass=profileContentTypeClass(response.contentType),shape={version:1,responseMode:inspectSummary?'summary':'paged',httpStatus:Math.max(100,Math.min(599,Number(response.status)||200)),contentTypeClass,bodyBytes:bodyTooLarge?2097152:Math.min(2097152,bytes.byteLength),parseClass:'not_binary',failureClass:'response_shape',decodedRows:0,decodedTotal:null,playlistIdHashes:[],topLevelFields:contentTypeClass==='json'||contentTypeClass==='text'?[]:profileTopLevelFields(bytes)};const knownBinaryEmpty=bytes.byteLength===0&&(contentTypeClass==='protobuf'||String(response.contentType||'').split(';',1)[0].trim().toLowerCase()==='application/octet-stream'),knownEnvelope=shape.topLevelFields.some(item=>inspectSummary?((item.field===1&&item.wire===2)||(item.field===8&&item.wire===2)||(item.field===9&&item.wire===0)):((item.field===1&&item.wire===2)||(item.field===2&&item.wire===0)));if(bodyTooLarge){shape.parseClass='oversize';shape.failureClass='response_shape';}else if(contentTypeClass==='json'||contentTypeClass==='text'){shape.parseClass='not_binary';shape.failureClass='content_type';}else if(!response.ok){shape.parseClass='not_binary';shape.failureClass='response_shape';}else if(bytes.byteLength===0&&!knownBinaryEmpty){shape.parseClass='not_binary';shape.failureClass='content_type';}else if(bytes.byteLength>0&&!knownEnvelope){shape.parseClass='malformed';shape.failureClass='response_shape';}else{try{const page=inspectSummary?decodeSpotifyProfileSummary(bytes,summaryLimit):decodeSpotifyProfilePlaylistPage(bytes);shape.parseClass='valid';shape.decodedRows=Math.min(200,page.publicPlaylists.length);shape.decodedTotal=Number.isInteger(page.totalPublicPlaylistsCount)&&page.totalPublicPlaylistsCount>=0&&page.totalPublicPlaylistsCount<=2147483647?page.totalPublicPlaylistsCount:null;const rowIds=page.publicPlaylists.map(profilePlaylistId);if(rowIds.length<=(inspectSummary?200:30)&&rowIds.every(id=>id))shape.playlistIdHashes=await Promise.all(rowIds.map(id=>sha256(`burrata:spotify:playlist-id:v1:${id}`)));const total=page.totalPublicPlaylistsCount,expected=inspectSummary?Math.min(summaryLimit,Math.max(0,total)):Math.min(inspectLimit,Math.max(0,total-inspectOffset));if(page.publicPlaylists.length!==expected)shape.failureClass='page_count';else{const ids=page.publicPlaylists.map(profilePlaylistId);if(ids.some(id=>!id))shape.failureClass='invalid_id';else if(ids.some((id,index)=>ids.indexOf(id)!==index))shape.failureClass='duplicate_id';else shape.failureClass='none';}}catch{shape.parseClass='malformed';shape.failureClass='response_shape';}}return {accountId:me.accountId,items:[],profileResponseShape:shape};}if(args.ownerId){const limit=Math.min(50,Math.max(1,Number(args.limit)||25)),maximumOffset=10000000,cursorLifetimeMs=24*60*60*1000;
      let owner=String(args.ownerId);
      if(/^https?:\/\//i.test(owner)){let parsed;try{parsed=new URL(owner);}catch{fail('UNSUPPORTED','Spotify playlist owner URL is invalid.');}if(parsed.protocol!=='https:'||parsed.hostname!=='open.spotify.com')fail('UNSUPPORTED','Only Spotify profile URLs are supported.');const match=parsed.pathname.replace(/\/+$/,'').replace(/\/playlists$/,'').match(/^\/user\/(.+)$/);if(!match)fail('UNSUPPORTED','Spotify owner URL must identify a user profile.');try{owner=decodeURIComponent(match[1]);}catch{fail('UNSUPPORTED','Spotify profile URL encoding is invalid.');}}
      if(owner.startsWith('spotify:user:'))owner=owner.slice('spotify:user:'.length);if(!owner||owner.length>180||/[\s\u0000-\u001f\u007f/\\?#]/u.test(owner))fail('UNSUPPORTED','Spotify user ID is invalid.');
      const ownerHash=await sha256(owner),accountHash=await sha256(me.accountId),token=args.cursor==null||String(args.cursor)==='0'?null:String(args.cursor);let offset=0,expectedMaxTotal=null,lastReportedTotal=null,previousPageStart=null,previousPageCount=null,previousPageLimit=null,previousPageHash=null,inconsistent=false;
      if(token){
        if(token.startsWith('sp-profile-v1:')||token.startsWith('sp-profile-v2:')||token.startsWith('sp-profile-v3:')||token.startsWith('sp-profile-v4:'))fail('CURSOR_RESET_REQUIRED','This Spotify profile cursor is from an older paging version. Refresh the profile to continue.');
        const match=token.match(/^sp-profile-v5:(\d+):(\d+):([a-f0-9]{64}):([a-f0-9]{64}):(\d+):(\d+):(\d+):(\d+):([a-f0-9]{64}):(\d+):([01])$/);
        if(!match)fail('UNSUPPORTED','Spotify public profile playlist cursor is invalid.');
        offset=Number(match[1]);expectedMaxTotal=Number(match[2]);const cursorOwnerHash=match[3],cursorAccountHash=match[4],expiresAt=Number(match[5]);previousPageStart=Number(match[6]);previousPageCount=Number(match[7]);previousPageLimit=Number(match[8]);previousPageHash=match[9];lastReportedTotal=Number(match[10]);inconsistent=match[11]==='1';
        if(!Number.isSafeInteger(offset)||offset<1||offset>maximumOffset||!Number.isSafeInteger(expectedMaxTotal)||expectedMaxTotal<0||expectedMaxTotal>2147483647||!Number.isSafeInteger(expiresAt)||expiresAt<=Date.now()||expiresAt>Date.now()+cursorLifetimeMs||!Number.isSafeInteger(previousPageStart)||previousPageStart<0||!Number.isSafeInteger(previousPageCount)||previousPageCount<1||previousPageCount>50||!Number.isSafeInteger(previousPageLimit)||previousPageLimit<previousPageCount||previousPageLimit>50||previousPageStart+previousPageLimit!==offset||!Number.isSafeInteger(lastReportedTotal)||lastReportedTotal<0||lastReportedTotal>2147483647)fail('CURSOR_RESET_REQUIRED','This Spotify profile cursor is invalid or expired. Refresh the profile to continue.');
        if(cursorOwnerHash!==ownerHash)fail('CURSOR_RESET_REQUIRED','This Spotify profile cursor belongs to a different owner. Refresh the profile to continue.');
        if(cursorAccountHash!==accountHash)fail('CURSOR_RESET_REQUIRED','This Spotify profile cursor belongs to a different account. Refresh the profile to continue.');
      }
      const profilePage=async(pageOffset,pageLimit,allowUnknownEmpty=false)=>{const url=`https://spclient.wg.spotify.com/user-profile-view/v3/profile/${encodeURIComponent(owner)}/playlists?offset=${pageOffset}&limit=${pageLimit}`,response=await fetchBounded(url,{responseType:'arraybuffer',credentials:'omit',redirect:'error',headers:{Authorization:`Bearer ${auth}`,Accept:'application/x-protobuf'}});if(response.status===401||response.status===403)fail('SIGN_IN_REQUIRED','Sign in to Spotify in the browser, then retry.');if(response.status===429)fail('RATE_LIMITED','Spotify is rate limiting profile requests. Try again shortly.');if(!response.ok)fail('PROVIDER_CHANGED',`Spotify profile playlist request failed (${response.status}).`);const bytes=new Uint8Array(await response.arrayBuffer()),kind=profileContentTypeClass(response.contentType);if(allowUnknownEmpty&&response.status===200&&bytes.byteLength===0&&(kind==='other'||kind==='missing'))return {publicPlaylists:[],totalPublicPlaylistsCount:lastReportedTotal??expectedMaxTotal??0,unverifiedEmptyTerminal:true};if(!profileResponseHasEnvelope(response.contentType,bytes))fail('PROVIDER_CHANGED','Spotify profile playlist response was not a recognized binary page.');return decodeSpotifyProfilePlaylistPage(bytes);};
      let previousIds=[];
      if(token){const anchor=await profilePage(previousPageStart,previousPageLimit);previousIds=anchor.publicPlaylists.map(profilePlaylistId);if(previousIds.length!==previousPageCount||previousIds.some(id=>!id)||await sha256(previousIds.join(','))!==previousPageHash)fail('PROVIDER_CHANGED','Spotify profile playlist boundary changed during browsing.');expectedMaxTotal=Math.max(expectedMaxTotal,anchor.totalPublicPlaylistsCount);if(anchor.totalPublicPlaylistsCount!==lastReportedTotal||anchor.totalPublicPlaylistsCount!==expectedMaxTotal||anchor.publicPlaylists.length!==Math.min(previousPageLimit,Math.max(0,expectedMaxTotal-previousPageStart)))inconsistent=true;}
      const page=await profilePage(offset,limit,!!token&&offset>0),reportedTotal=page.totalPublicPlaylistsCount;expectedMaxTotal=Math.max(expectedMaxTotal??0,reportedTotal);if(page.unverifiedEmptyTerminal||lastReportedTotal!==null&&(reportedTotal!==lastReportedTotal||reportedTotal!==expectedMaxTotal))inconsistent=true;
      const expectedLength=Math.min(limit,Math.max(0,expectedMaxTotal-offset));if(page.publicPlaylists.length!==expectedLength)inconsistent=true;
      const pageIds=page.publicPlaylists.map(profilePlaylistId);if(pageIds.some((id,index)=>!id||pageIds.indexOf(id)!==index))fail('PROVIDER_CHANGED','Spotify profile playlist entries were not recognized or were duplicated.');if(pageIds.some(id=>previousIds.includes(id)))inconsistent=true;
      const safeArtwork=value=>{if(typeof value!=='string'||!value)return null;try{const parsed=new URL(value);return parsed.protocol==='https:'&&!parsed.username&&!parsed.password?value:null;}catch{return null;}},items=page.publicPlaylists.map((data,index)=>{const id=pageIds[index],ownerUri=String(data.ownerUri||''),ownerMatch=ownerUri.match(/^spotify:user:([^:\s\u0000-\u001f\u007f/\\?#]+)$/u),legacyMatch=String(data.uri||'').match(/^spotify:user:([^:\s\u0000-\u001f\u007f/\\?#]+):playlist:[A-Za-z0-9]{22}$/u),ownerId=ownerMatch?.[1]||legacyMatch?.[1]||null;return {id,provider:'spotify',title:data.name||'Untitled playlist',url:`https://open.spotify.com/playlist/${id}`,ownerId,ownerUrl:ownerId?`https://open.spotify.com/user/${encodeURIComponent(ownerId)}`:null,ownerName:data.ownerName||null,artworkUrl:safeArtwork(data.imageUrl),total:null,visibility:'public',isPublic:true,canEdit:false};});
      const nextOffset=offset+limit,hasProgress=items.length>0,nextCanContinue=nextOffset<maximumOffset&&(nextOffset<expectedMaxTotal||inconsistent),nextCursor=hasProgress&&nextCanContinue?`sp-profile-v5:${nextOffset}:${expectedMaxTotal}:${ownerHash}:${accountHash}:${Date.now()+cursorLifetimeMs}:${offset}:${pageIds.length}:${limit}:${await sha256(pageIds.join(','))}:${reportedTotal}:${inconsistent?'1':'0'}`:null,atOffsetLimit=nextOffset>=maximumOffset&&nextOffset<expectedMaxTotal,truncated=inconsistent||atOffsetLimit||(!nextCursor&&nextOffset<expectedMaxTotal),complete=!nextCursor&&!truncated&&offset+items.length>=expectedMaxTotal;
      const totalCount=expectedMaxTotal===0&&(items.length>0||inconsistent)?null:expectedMaxTotal;
      return {accountId:me.accountId,items,nextCursor,totalCount,truncated,complete,snapshotConsistency:'progressive'};
}const limit=Math.min(50,Math.max(1,Number(args.limit)||25)),offset=Number(cursor(args.cursor)),body=await gql('libraryV3',{filters:['Playlists'],order:null,textFilter:'',features:['LIKED_SONGS','YOUR_EPISODES_V2','PRERELEASES','EVENTS'],limit,offset,flatten:true,expandedFolders:[],folderUri:null,includeFoldersWhenFlattening:false},auth,hashes);const library=body.data?.me?.libraryV3;if(!library)fail('PROVIDER_CHANGED','Spotify playlist library response was not recognized.');const rawItems=Array.isArray(library.items)?library.items:[],unsupportedCollectionCount=rawItems.filter(x=>/:collection(?::|$)/.test(String(x.item?.data?.uri||x.item?.data?._uri||''))).length,items=rawItems.map(x=>{const wrapper=x.item||{},data=wrapper.data||{};return /Playlist/i.test(wrapper.__typename||'')?spotifyPlaylist(data,null,me.accountId):null;}).filter(Boolean),consumed=rawItems.length,rawTotal=library.totalCount,total=rawTotal===null||rawTotal===undefined||rawTotal===''?null:Number(rawTotal),hasMore=total===null?consumed>=limit:offset+consumed<total;return {accountId:me.accountId,items,nextCursor:consumed>0&&hasMore?String(offset+consumed):null,...(unsupportedCollectionCount?{complete:false,truncated:true,unsupportedCollectionCount}: {})};}
    if(operation==='getTrack'){
      const trackId=String(args.trackId||'');
      if(!/^[A-Za-z0-9]{22}$/.test(trackId))fail('UNSUPPORTED','Spotify track ID is invalid.');
      const body=await spotifyCatalog(`https://api.spotify.com/v1/tracks/${encodeURIComponent(trackId)}`,auth,'TRACK_NOT_FOUND');
      if(body.id!==trackId)fail('PROVIDER_CHANGED','Spotify returned a different track than requested.');
      const track=spotifyTrack(body,null);
      if(!track)fail('PROVIDER_CHANGED','Spotify track response was not recognized.');
      return {accountId:me.accountId,items:[{id:track.trackId,kind:'track',title:track.title,subtitle:track.artist,url:track.url,artworkUrl:track.artworkUrl,data:{...track,id:track.trackId,provider:'spotify'}}]};
    }
    if(operation==='getTrackCredits'){
      const trackId=String(args.trackId||''),trackTitle=String(args.trackTitle||''),mainArtistId=String(args.mainArtistId||'');
      const expectedDurationMilliseconds=args.durationMilliseconds;
      const expectedArtistIds=args.artistIds;
      if(!/^[A-Za-z0-9]{22}$/.test(trackId)||!trackTitle.trim()||trackTitle.length>512||/[\u0000-\u001f\u007f]/u.test(trackTitle)||!/^[A-Za-z0-9]{22}$/.test(mainArtistId)||!Number.isSafeInteger(expectedDurationMilliseconds)||expectedDurationMilliseconds<=0||expectedDurationMilliseconds>86400000||!Array.isArray(expectedArtistIds)||expectedArtistIds.length<1||expectedArtistIds.length>64||expectedArtistIds[0]!==mainArtistId||expectedArtistIds.some(id=>typeof id!=='string'||!/^[A-Za-z0-9]{22}$/.test(id))||new Set(expectedArtistIds).size!==expectedArtistIds.length)fail('UNSUPPORTED','Spotify track-credit request is invalid.');
      const trackUri=`spotify:track:${trackId}`,artistUri=`spotify:artist:${mainArtistId}`,limit=64;
      const rows=[],pageLimit=64,maxRows=128,maxPages=2,seenRows=new Set(),seenPages=new Set();
      let offset=0,pagesFetched=0,paginationTerminal=false,paginationStatus='unknown',total=null;
      while(pagesFetched<maxPages){
        const body=await gql('queryNpvArtist',{artistUri,trackUri,contributorsLimit:pageLimit,contributorsOffset:offset,enableRelatedVideos:false,enableRelatedAudioTracks:false},auth,hashes);
        const track=body?.data?.trackUnion;
        // This first-party operation binds the track only through the exact trackUri variable.
        // Current response shape has no uri/name/duration echo; do not mislabel request metadata as provider echo.
        if(!track||track.__typename!=='Track')fail('PROVIDER_CHANGED','Spotify track-credit response was not a Track.');
        const echoedUris=[track.uri,track._uri].filter(value=>value!==undefined&&value!==null);
        if(echoedUris.some(value=>typeof value!=='string'||value!==trackUri)||track.id!=null&&track.id!==trackId)fail('PROVIDER_CHANGED','Spotify returned a different track-credit identity.');
        const echoedTitle=track.name??track.identityTrait?.name;
        if(echoedTitle!=null&&(typeof echoedTitle!=='string'||echoedTitle!==trackTitle))fail('PROVIDER_CHANGED','Spotify returned a conflicting track-credit title.');
        const echoedDuration=track.durationMilliseconds??track.duration?.totalMilliseconds??track.duration;
        if(echoedDuration!=null&&(typeof echoedDuration!=='number'||echoedDuration!==expectedDurationMilliseconds))fail('PROVIDER_CHANGED','Spotify returned a conflicting track-credit duration.');
        if(Array.isArray(track.artists?.items)){
          const echoedArtistIds=track.artists.items.map(item=>String(item?.uri||'').match(/^spotify:artist:([A-Za-z0-9]{22})$/)?.[1]||'');
          if(echoedArtistIds.length!==expectedArtistIds.length||echoedArtistIds.some((id,index)=>id!==expectedArtistIds[index]))fail('PROVIDER_CHANGED','Spotify returned conflicting track-credit artists.');
        }
        const contributors=track.creditsTrait?.contributors,items=contributors?.items;
        if(!Array.isArray(items)||items.length>pageLimit||offset+items.length>maxRows)fail('PROVIDER_CHANGED','Spotify track-credit rows were absent or malformed.');
        const pageSignature=JSON.stringify(items);
        if(seenPages.has(pageSignature))fail('PROVIDER_CHANGED','Spotify repeated a track-credit page.');
        seenPages.add(pageSignature);
        const rawTotal=contributors.totalCount,pageTotal=rawTotal==null?null:(Number.isSafeInteger(rawTotal)?rawTotal:typeof rawTotal==='string'&&/^(?:0|[1-9]\d*)$/.test(rawTotal)?Number(rawTotal):NaN);
        if(pageTotal!==null&&(!Number.isSafeInteger(pageTotal)||pageTotal<offset+items.length||pageTotal>10000||total!==null&&total!==pageTotal))fail('PROVIDER_CHANGED','Spotify track-credit pagination metadata was malformed.');
        if(pageTotal!==null)total=pageTotal;
        pagesFetched+=1;
        if(items.length===0){if(total!==null&&offset!==total)fail('PROVIDER_CHANGED','Spotify track-credit count did not match its terminal page.');paginationTerminal=true;paginationStatus='terminal';break;}
        for(const item of items){
          const name=typeof item?.name==='string'?item.name.trim():'';
          const role=typeof item?.role==='string'?item.role.trim():'';
          const roleGroup=typeof item?.roleGroup?.name==='string'?item.roleGroup.name.trim():'';
          const uri=typeof item?.uri==='string'&&/^spotify:artist:[A-Za-z0-9]{22}$/.test(item.uri)?item.uri:null;
          if(!name||name.length>512||/[\u0000-\u001f\u007f]/u.test(name)||!role||role.length>128||/[\u0000-\u001f\u007f]/u.test(role)||!roleGroup||roleGroup.length>128||/[\u0000-\u001f\u007f]/u.test(roleGroup)||item?.uri!=null&&!uri)fail('PROVIDER_CHANGED','Spotify track-credit rows were malformed.');
          const rowKey=JSON.stringify([name,role,roleGroup,uri]);
          if(seenRows.has(rowKey))fail('PROVIDER_CHANGED','Spotify repeated a track-credit row.');
          seenRows.add(rowKey);
          rows.push({name,role,roleGroup,artistUri:uri});
        }
        offset+=items.length;
        if(total!==null&&offset===total){paginationTerminal=true;paginationStatus='terminal';break;}
        if(offset>=maxRows){paginationStatus='bounded';break;}
      }
      if(!paginationTerminal&&paginationStatus==='unknown')paginationStatus='bounded';
      const performerRows=rows.filter(row=>row.roleGroup.toLowerCase()==='performers');
      const genericArtistRows=rows.filter(row=>row.roleGroup.toLowerCase()==='artist');
      const rowsWellFormed=rows.every(row=>Boolean(row.role&&row.roleGroup));
      return {accountId:me.accountId,spotifyTrackCredits:{provider:'spotify',operation:'queryNpvArtist',queryHash:'e1ae46a21911a3075c1aa29bf09a6c60f9a45b6a2b1132429f10ad06c299b5d7',binding:{trackId,trackUri,trackTitle,expectedDurationMilliseconds,artistIds:expectedArtistIds,mainArtistUri:artistUri,bindsThrough:'exact queryNpvArtist trackUri variable',providerEchoedTrackIdentity:false},credits:{paginationStatus,paginationTerminal,pagesFetched,rowCount:rows.length,totalCount:total,rows,rowsWellFormed,roleEvidenceComplete:false,performerCreditsComplete:false,performerPreview:performerRows.map(row=>({name:row.name,role:row.role,artistUri:row.artistUri})),genericArtistCreditPreview:genericArtistRows.map(row=>({name:row.name,role:row.role,artistUri:row.artistUri})),classificationReady:false}}};
    }
    if(operation==='getArtistTracks'){
      const artistId=String(args.artistId||'');
      if(!/^[A-Za-z0-9]{22}$/.test(artistId))fail('UNSUPPORTED','Spotify artist ID is invalid.');
      const cursorValue=args.cursor==null?'0':String(args.cursor);
      if(!/^(?:0|[1-9]\d{0,5})$/.test(cursorValue)||Number(cursorValue)>100000)fail('UNSUPPORTED','Spotify artist track cursor is invalid.');
      const offset=Number(cursorValue),limit=30,listUri=`spotify:list:popular-release-segments-main-roles:artist_${artistId}`;
      const body=await gql('getListsContents',{uris:[listUri],offset,limit},auth,hashes,args.inspectResponseShape===true),lists=body.data?.lists;
      if(args.inspectResponseShape===true)return {accountId:me.accountId,artistId,responseShape:artistListResponseShape(body,listUri,offset,limit)};
      // The pinned Spotify getListContents projection need not echo a URI; reject a conflicting explicit echo.
      if(!Array.isArray(lists)||lists.length!==1||lists[0]?.__typename!=='List'||Object.prototype.hasOwnProperty.call(lists[0],'uri')&&lists[0].uri!==listUri)fail('PROVIDER_CHANGED','Spotify returned a different artist track list.');
      const list=lists[0].items;
      if(!list||!Array.isArray(list.items)||list.items.length>limit)fail('PROVIDER_CHANGED','Spotify artist track page was not recognized.');
      const total=list.totalCount==null?null:Number(list.totalCount);
      if(total!==null&&(!Number.isSafeInteger(total)||total<0||total>100000))fail('PROVIDER_CHANGED','Spotify artist track count was invalid.');
      if(total!==null&&offset+list.items.length>total)fail('PROVIDER_CHANGED','Spotify artist track page exceeded its reported count.');
      const items=list.items.map((row,index)=>{
        const wrapper=row?.entity,data=wrapper?.data,uri=wrapper?._uri,id=typeof uri==='string'?uri.match(/^spotify:track:([A-Za-z0-9]{22})$/)?.[1]:null;
        if(wrapper?.__typename!=='EntityResponseWrapper'||data?.__typename!=='Entity'||data.entityTypeTrait?.__typename!=='EntityTypeTrait'||data.entityTypeTrait.type!=='ENTITY_TYPE_TRACK'||!id||spotifyTrackId(data,wrapper)!==id)fail('PROVIDER_CHANGED','Spotify artist track identity was not recognized.');
        const identity=data.identityTrait;
        if(identity?.__typename!=='IdentityTrait'||typeof identity.name!=='string'||!identity.name.trim()||!Array.isArray(identity.contributors?.items))fail('PROVIDER_CHANGED','Spotify artist track metadata was not recognized.');
        const contributors=identity.contributors.items;
        if(contributors.some(credit=>!credit||typeof credit.name!=='string'||credit.uri!=null&&!/^spotify:artist:[A-Za-z0-9]{22}$/.test(credit.uri)))fail('PROVIDER_CHANGED','Spotify artist track contributors were not recognized.');
        const artist=contributors.map(credit=>credit.name.trim()).filter(Boolean).join(', '),experience=data.consumptionExperienceTrait;
        const duration=experience?.__typename==='ConsumptionExperienceTrait'?experience.duration:null;
        const scalar=value=>typeof value==='number'||typeof value==='string'&&/^\d+$/.test(value)?Number(value):NaN;
        const seconds=duration?.seconds==null?0:scalar(duration.seconds),nanos=duration?.nanoSeconds==null?0:scalar(duration.nanoSeconds);
        const durationSeconds=duration&&(duration.seconds!=null||duration.nanoSeconds!=null)&&Number.isSafeInteger(seconds)&&seconds>=0&&Number.isInteger(nanos)&&nanos>=0&&nanos<1000000000&&seconds+nanos/1e9>0?seconds+nanos/1e9:null;
        const visual=data.visualIdentityTrait,image=visual?.__typename==='VisualIdentityTrait'?visual.squareCoverImage?.image?.data:null;
        const rawArtwork=image?.__typename==='ImageV2'?images(image.sources):null;
        let artworkUrl=null;if(typeof rawArtwork==='string'){try{const parsed=new URL(rawArtwork);if(parsed.protocol==='https:'&&!parsed.username&&!parsed.password)artworkUrl=parsed.href;}catch{}}
        const parent=identity.contentHierarchyParent,parentUris=[parent?.uri,parent?._uri].filter(value=>value!==undefined&&value!==null),recognizedParentIds=parentUris.filter(value=>typeof value==='string').map(value=>value.match(/^spotify:album:([A-Za-z0-9]{22})$/)?.[1]).filter(Boolean);if(recognizedParentIds.length>1&&recognizedParentIds.some(value=>value!==recognizedParentIds[0]))fail('PROVIDER_CHANGED','Spotify returned conflicting album identities.');const parentAlbumId=parentUris.length>0&&recognizedParentIds.length===parentUris.length?recognizedParentIds[0]:null,album=parentAlbumId&&parent?.identityTrait?.__typename==='IdentityTrait'&&typeof parent.identityTrait.name==='string'?parent.identityTrait.name:'';
        const recordingContext={};if(parentAlbumId){recordingContext.albumId=parentAlbumId;recordingContext.albumUri=`spotify:album:${parentAlbumId}`;}const ordinal=value=>typeof value==='number'&&Number.isSafeInteger(value)&&value>=1&&value<=10000?value:null;const trackNumber=ordinal(data.trackNumber),discNumber=ordinal(data.discNumber);if(trackNumber!==null)recordingContext.trackNumber=trackNumber;if(discNumber!==null)recordingContext.discNumber=discNumber;const isrc=data.externalIds?.isrc??data.isrc;if(typeof isrc==='string'&&/^[A-Za-z0-9]{12}$/.test(isrc))recordingContext.isrc=isrc.toUpperCase();const releaseDate=parentAlbumId?(parent?.date?.isoString??parent?.date?.year):null;if(typeof releaseDate==='string'&&/^(?:\d{4}|\d{4}-\d{2}-\d{2})$/.test(releaseDate))recordingContext.releaseDate=releaseDate;
        const plays=reportedPlays(data);
        return {entryId:typeof row.uid==='string'&&row.uid.length<=180?row.uid:null,trackId:id,title:identity.name.trim(),artist,album,durationSeconds,url:`https://open.spotify.com/track/${id}`,artworkUrl,available:Boolean(artist),position:offset+index+1,...(Object.keys(recordingContext).length?{recordingContext}:{}),...(plays===null?{}:{plays})};
      });
      const nextOffset=offset+items.length,hasMore=total===null?items.length===limit:nextOffset<total,nextCursor=items.length&&hasMore&&nextOffset<=100000?String(nextOffset):null;
      return {accountId:me.accountId,artistId,items,total,nextCursor};
    }
    if(operation==='getArtist'||operation==='getArtistAlbums'||operation==='getAlbum'||operation==='getAlbumTracks'){
      const artistId=String(args.artistId||''),albumId=String(args.albumId||'');
      if(['getArtist','getArtistAlbums'].includes(operation)&&! /^[A-Za-z0-9]{22}$/.test(artistId))fail('UNSUPPORTED','Spotify artist ID is invalid.');
      if(['getAlbum','getAlbumTracks'].includes(operation)&&! /^[A-Za-z0-9]{22}$/.test(albumId))fail('UNSUPPORTED','Spotify album ID is invalid.');
      const count=value=>{if(value===null||value===undefined||value==='')return null;const number=Number(value);return Number.isSafeInteger(number)&&number>=0?number:null;};
      const checkedUnion=(body,key,id,kind,identityRequired=true)=>{const entity=body?.data?.[key];if(entity?.__typename==='NotFound')fail(`${kind.toUpperCase()}_NOT_FOUND`,`Spotify ${kind} was not found.`);if(!entity||entity.__typename!==kind[0].toUpperCase()+kind.slice(1))fail('PROVIDER_CHANGED',`Spotify ${kind} response was not recognized.`);const returnedUri=first(entity.uri,entity._uri),returnedId=first(returnedUri?.split(':').pop(),entity._uri?.split(':').pop(),entity.id);if(returnedId&&returnedId!==id)fail('PROVIDER_CHANGED',`Spotify returned a different ${kind} than requested.`);if(returnedUri&&returnedUri!==`spotify:${kind}:${id}`)fail('PROVIDER_CHANGED',`Spotify returned a different ${kind} than requested.`);if(identityRequired&&!returnedId)fail('PROVIDER_CHANGED',`Spotify ${kind} identity was missing.`);return entity;};
      if(operation==='getArtist'){
        const body=await gql('queryArtistMinimal',{uri:`spotify:artist:${artistId}`},auth,hashes);
        const raw=checkedUnion(body,'artistUnion',artistId,'artist'),artist=spotifyArtist(raw);if(!artist||artist.id!==artistId||!artist.title)fail('PROVIDER_CHANGED','Spotify artist response was not recognized.');
        return {accountId:me.accountId,artist};
      }
      if(operation==='getArtistAlbums'){
        const requestedLimit=Number(args.limit),limit=Number.isFinite(requestedLimit)&&requestedLimit>0?Math.min(20,Math.floor(requestedLimit)):20,cursorValue=args.cursor==null?'0':String(args.cursor);
        if(!/^(?:0|[1-9]\d{0,5})$/.test(cursorValue))fail('UNSUPPORTED','Spotify artist release cursor is invalid.');
        const offset=Number(cursorValue);if(!Number.isSafeInteger(offset)||offset>100000)fail('UNSUPPORTED','Spotify artist release cursor is invalid.');
        const body=await gql('queryArtistDiscographyAll',{uri:`spotify:artist:${artistId}`,offset,limit,order:'DATE_DESC'},auth,hashes),raw=checkedUnion(body,'artistUnion',artistId,'artist',false),discography=raw.discography?.all;
        if(!discography||!Array.isArray(discography.items))fail('PROVIDER_CHANGED','Spotify artist release response was not recognized.');
        const total=count(discography.totalCount),rawItems=discography.items,items=[];let unrecognized=0;
        for(const group of rawItems){const release=Array.isArray(group?.releases?.items)?group.releases.items[0]:null;if(!release){unrecognized+=1;continue;}const releaseUri=first(release.uri,release._uri),releaseId=releaseUri?.match(/^spotify:album:([A-Za-z0-9]{22})$/)?.[1]||first(release.id);if(releaseUri&&!/^spotify:album:[A-Za-z0-9]{22}$/.test(releaseUri)){unrecognized+=1;continue;}const album=spotifyAlbum(release);if(!album||!releaseId||!/^[A-Za-z0-9]{22}$/.test(String(releaseId))||album.id!==releaseId){unrecognized+=1;continue;}items.push(album);}
        const hasMore=total===null?rawItems.length>=limit:offset+rawItems.length<total,nextCursor=rawItems.length&&hasMore?String(offset+rawItems.length):null;
        return {accountId:me.accountId,artistId,items,total,nextCursor,unrecognizedCount:unrecognized};
      }
      if(operation==='getAlbum'){
        const body=await gql('getAlbum',{uri:`spotify:album:${albumId}`,locale:'',offset:0,limit:50},auth,hashes),raw=checkedUnion(body,'albumUnion',albumId,'album'),album=spotifyAlbum(raw);if(!album||album.id!==albumId)fail('PROVIDER_CHANGED','Spotify album response was not recognized.');
        return {accountId:me.accountId,album};
      }
      const requestedLimit=Number(args.limit),limit=Number.isFinite(requestedLimit)&&requestedLimit>0?Math.min(50,Math.floor(requestedLimit)):30,cursorValue=args.cursor==null?'0':String(args.cursor);
      if(!/^(?:0|[1-9]\d{0,5})$/.test(cursorValue))fail('UNSUPPORTED','Spotify album track cursor is invalid.');
      const offset=Number(cursorValue);if(!Number.isSafeInteger(offset)||offset>100000)fail('UNSUPPORTED','Spotify album track cursor is invalid.');
      const body=await gql('getAlbum',{uri:`spotify:album:${albumId}`,locale:'',offset,limit},auth,hashes),raw=checkedUnion(body,'albumUnion',albumId,'album'),tracks=raw.tracksV2;
      if(!tracks||!Array.isArray(tracks.items))fail('PROVIDER_CHANGED','Spotify album track response was not recognized.');
      const items=[];let unrecognizedCount=0;
      tracks.items.forEach((wrapper,index)=>{
        const data=wrapper?.track,track=spotifyTrack(data,null);
        if(!track){unrecognizedCount+=1;return;}
        const id=track.trackId;
        const playable=typeof data.playability?.playable==='boolean'?data.playability.playable:null,linkedTrack=data.relinkingInformation?.linkedTrack;if (typeof data.version === 'string' && data.version.trim() && data.version.length <= 256) track.version = data.version.trim();
        items.push({...track,provider:'spotify',id,albumId,albumUri:`spotify:album:${albumId}`,position:offset+index+1,discNumber:count(data.discNumber),trackNumber:count(data.trackNumber),durationMilliseconds:count(data.duration?.totalMilliseconds),isPlayable:playable,isExplicit:data.contentRating?.label==='EXPLICIT',contentRating:data.contentRating?.label??null,isSaved:typeof data.saved==='boolean'?data.saved:null,linkedUri:linkedTrack?.__typename==='Track'?linkedTrack.uri||null:null,hasAssociatedVideo:(count(data.associationsV3?.videoAssociations?.totalCount)||0)>0});
      });
      const total=count(tracks.totalCount),hasMore=total===null?tracks.items.length>=limit:offset+tracks.items.length<total,nextCursor=tracks.items.length&&hasMore?String(offset+tracks.items.length):null;
      return {accountId:me.accountId,albumId,album:spotifyAlbum(raw),items,total,nextCursor,reportedTotal:catalogCount(tracks.totalCount),rawCount:tracks.items.length,unrecognizedCount,...(offset>=50?{pagingQualification:'experimental-offset'}:{})};
    }
    const publicPlaylistVerified=(raw,id,offset)=>{
      const uri=`spotify:playlist:${id}`;
      const identities=[['id',id],['uri',uri],['_uri',uri]];
      if(!identities.some(([key,expected])=>raw[key]===expected)
        ||identities.some(([key,expected])=>Object.hasOwn(raw,key)&&raw[key]!==expected))return false;
      let confirmed=false;
      const check=(key,value)=>{
        switch(key.toLowerCase()){
          case 'visibility': {
            const isPublic=typeof value==='string'&&value.toLowerCase()==='public';
            confirmed=confirmed||isPublic;
            return isPublic;
          }
          case 'public': case 'ispublic':
            confirmed=confirmed||value===true;
            return value===true;
          case 'collaborative': case 'iscollaborative': case 'unlisted': case 'isunlisted':
          case 'private': case 'isprivate':
            return value===false;
          default: return true;
        }
      };
      const checkFields=object=>Object.entries(object).every(([key,value])=>check(key,value));
      if(!checkFields(raw))return false;
      for(const attributes of [raw.attributes,raw.playlistAttributes]){
        if(attributes&&typeof attributes==='object'&&!Array.isArray(attributes)&&!checkFields(attributes))return false;
        const items=Array.isArray(attributes)?attributes:Array.isArray(attributes?.items)?attributes.items:[];
        for(const item of items){
          if(['key','name','label'].some(field=>typeof item?.[field]==='string'&&!check(item[field],item.value)))return false;
        }
      }
      const unsigned=value=>{
        const n=typeof value==='number'||typeof value==='string'&&/^\d+$/.test(value)?Number(value):null;
        return Number.isSafeInteger(n)&&n>=0?n:null;
      };
      for(const page of [raw.content,raw.content?.pagingInfo]){
        if(page&&Object.hasOwn(page,'offset')&&unsigned(page.offset)!==offset)return false;
      }
      return confirmed&&Array.isArray(raw.content?.items)&&unsigned(raw.content.totalCount)!==null;
    };
    if(operation==='getPlaylist'){
      const id=String(args.playlistId||'');
      if(!/^[A-Za-z0-9]{10,64}$/.test(id))fail('UNSUPPORTED','Spotify playlist ID is invalid.');
      const limit=Math.min(100,Math.max(1,Number(args.limit)||50)),offset=Number(cursor(args.cursor));
      const body=await gql('fetchPlaylist',{uri:`spotify:playlist:${id}`,offset,limit,enableWatchFeedEntrypoint:false},auth,hashes);
      const raw=body.data?.playlistV2;
      if(!raw?.content)fail('PROVIDER_CHANGED','Spotify playlist response was not recognized.');
      const playlist=spotifyPlaylist(raw,null,me.accountId),rawItems=Array.isArray(raw.content.items)?raw.content.items:[];
      const entries=rawItems.map(item=>{
        const wrapper=item?.itemV2||{},data=wrapper.data||{},uid=first(item?.uid,wrapper.uid)||null;
        return spotifyTrack(wrapper.data,uid,wrapper)||{entryId:uid,trackId:null,title:first(data.name,data.title)||'Unavailable track',artist:'',album:'',durationSeconds:null,url:null,artworkUrl:null,available:false};
      });
      const rawTotal=raw.content.totalCount,total=rawTotal===null||rawTotal===undefined||rawTotal===''?null:Number(rawTotal);
      const consumed=rawItems.length,hasMore=total===null?consumed>=limit:offset+consumed<total;
      return {accountId:me.accountId,playlist,publicPlaylistVerified:publicPlaylistVerified(raw,id,offset),entries,
        nextCursor:consumed>0&&hasMore?String(offset+consumed):null,total,
        revision:first(raw.revisionId,raw.snapshotId,raw.revision)||null,complete:!hasMore};
    }
    if(['addTracks','removeTracks','moveTracks'].includes(operation)){const id=String(args.playlistId||'');if(!/^[A-Za-z0-9]{10,64}$/.test(id))fail('UNSUPPORTED','Spotify playlist ID is invalid.');let name,variables;if(operation==='addTracks'){const uris=args.trackUris;if(!Array.isArray(uris)||!uris.length||uris.length>100||uris.some(x=>!/^spotify:track:[A-Za-z0-9]{10,64}$/.test(x)))fail('UNSUPPORTED','Track URIs must be Spotify track IDs.');name='addToPlaylist';variables={playlistUri:`spotify:playlist:${id}`,playlistItemUris:uris,newPosition:{moveType:'BOTTOM_OF_PLAYLIST',fromUid:null}};}else if(operation==='removeTracks'){const ids=args.entryIds;if(!Array.isArray(ids)||!ids.length||ids.length>100||ids.some(x=>typeof x!=='string'||x.length>180))fail('UNSUPPORTED','Playlist entry IDs are invalid.');name='removeFromPlaylist';variables={playlistUri:`spotify:playlist:${id}`,uids:ids};}else{const ids=args.entryIds;if(!Array.isArray(ids)||!ids.length||ids.length>100||ids.some(x=>typeof x!=='string'||x.length>180))fail('UNSUPPORTED','Playlist entry IDs are invalid.');if(args.beforeEntryId!=null&&(typeof args.beforeEntryId!=='string'||args.beforeEntryId.length>180))fail('UNSUPPORTED','The destination entry ID is invalid.');name='moveItemsInPlaylist';variables={playlistUri:`spotify:playlist:${id}`,uids:ids,newPosition:args.beforeEntryId?{moveType:'BEFORE_UID',fromUid:args.beforeEntryId}:{moveType:'BOTTOM_OF_PLAYLIST',fromUid:null}};}await gql(name,variables,auth,hashes);return {accountId:me.accountId,receipt:{provider:'spotify',operation,playlistId:id,submittedAt:new Date().toISOString()}};}
    fail('UNSUPPORTED',`Unsupported Spotify operation: ${operation}`);
  };
  try{
    if(provider==='spotify'&&operation==='listPlaylists'&&!args.ownerId&&typeof args.cursor==='string'&&args.cursor.startsWith('sp-profile-'))fail('CURSOR_RESET_REQUIRED','This Spotify profile cursor requires its original owner. Refresh the profile to continue.');
    if(provider!=='spotify')fail('UNSUPPORTED',`Unsupported provider: ${provider}`);
    if(!location.hostname.endsWith('spotify.com'))fail('PROVIDER_CHANGED','Spotify is not open in this tab.');
    return await spotify();
  }catch(error){return {__burrataProviderError:{code:error?.code||'PROVIDER_CHANGED',message:String(error?.message||'Provider request failed.')}};}
}
  globalThis.BurrataSpotifyProvider = { run: runSpotifyProviderOperation };
})();
