import test from 'node:test';
import {readFileSync} from 'node:fs';
import assert from 'node:assert/strict';
import {JSDOM} from 'jsdom';
import {extract,extractTrackSelection,mergeSnapshots,providerFor,isVerification} from '../parsers.js';
const doc=(html,url='https://www.last.fm/charts')=>new JSDOM(html,{url}).window.document;
test('Traxsource preserves explicit rank, version and contributor separation',()=>{
 const s=extract(doc('<h1>Deep House Top 100</h1><div class="trk-row"><span class="tnum">8</span><div class="title"><a href="/track/123/hello">Hello</a><span class="version">Extended Mix</span> (6:32)</div><div class="artists"><a>Artist</a><span class="remixers"><a>Remixer</a></span></div><div class="label">Label</div></div>'),'https://www.traxsource.com/genre/13/deep-house/top');
 assert.equal(s.entries[0].artist,'Artist');assert.equal(s.entries[0].rank,8);assert.equal(s.entries[0].durationSeconds,392);assert.equal(s.expectedTotal,100);assert.equal(mergeSnapshots([s]).complete,false);
});
test('Traxsource capture preserves a malformed clock without turning it into a runtime',()=>{
 const page=doc('<h1>Chart</h1><div class="trk-row"><span class="tnum">5</span><div class="title"><a href="/track/1494176/plastico-bugz-in-the-attic-remix">Plastico (Bugz In The Attic Remix)</a><span class="version">(6:90)</span></div><div class="artists"><a href="/artist/37/willie-colon">Willie Colon</a><a href="/artist/11707/ruben-blades">Ruben Blades</a></div></div>');
 const [track]=extract(page,'https://www.traxsource.com/genre/19/afro-latin-brazilian/top').entries;
 assert.equal(track.durationSeconds,null);
 assert.equal(track.version,'(6:90)');
 assert.equal(track.title,'Plastico (Bugz In The Attic Remix)');
});
test('Traxsource track capture reads an hours clock in full and rejects a malformed one',()=>{
 const url='https://www.traxsource.com/track/123/long-road';
 const capture=clock=>extract(doc(`<main><h1>Long Road</h1><a href="/artist/42/Elena">Elena</a><span class="track-length">${clock}</span></main>`),url).entries[0].durationSeconds;
 assert.equal(capture('1:02:03'),3723);
 assert.equal(capture('1:02:90'),null);
 assert.equal(capture('1:90:03'),null);
});
test('context-menu selection returns only the exact rendered public track link',()=>{
 const url='https://www.traxsource.com/genre/13/deep-house/top';
 const page=doc('<h1>Deep House Top 2</h1><div class="trk-row"><span class="tnum">1</span><div class="title"><a href="/track/123/hello">Hello</a><span class="version">Extended Mix</span></div><div class="artists"><a>Artist</a></div></div><div class="trk-row"><span class="tnum">2</span><div class="title"><a href="/track/456/world">World</a></div><div class="artists"><a>Other Artist</a></div></div>',url);
 const result=extractTrackSelection(page,url,'https://www.traxsource.com/track/123/hello?from=chart');
 assert.equal(result.snapshot.entries.length,1);assert.equal(result.snapshot.entries[0].providerId,'123');
 assert.equal(result.snapshot.complete,false);assert.equal(result.snapshot.expectedTotal,null);
 assert.throws(()=>extractTrackSelection(page,url,'https://www.traxsource.com/track/999/missing'),/not uniquely rendered/);
 assert.throws(()=>extractTrackSelection(page,url),/Right-click a track link/);
});
test('Traxsource and Beatport detail pages provide one track when charts omit the current row',()=>{
 const tx=extract(doc('<main><h1>Long Road</h1><a href="/artist/42/Elena">Elena</a><span class="version">Extended Mix</span><span class="track-length">6:12</span></main>'),'https://www.traxsource.com/track/123/long-road');
 assert.equal(tx.entries.length,1);assert.equal(tx.entries[0].providerId,'123');assert.equal(tx.entries[0].artist,'Elena');assert.equal(tx.entries[0].version,'Extended Mix');assert.equal(tx.entries[0].durationSeconds,372);
 const bp=extract(doc(`<main><h1>Night Drive</h1><script type="application/ld+json">${JSON.stringify({'@type':'MusicRecording',name:'Night Drive',url:'https://www.beatport.com/track/night-drive/456',byArtist:{'@type':'MusicGroup',name:'DJ North'}})}</script></main>`),'https://www.beatport.com/track/night-drive/456');
 assert.equal(bp.entries.length,1);assert.equal(bp.entries[0].providerId,'456');assert.equal(bp.entries[0].artist,'DJ North');
 const unknown=extract(doc('<main><h1>Unknown</h1></main>'),'https://www.traxsource.com/track/789/unknown');assert.equal(unknown.entries.length,0);
});
test('SoundCloud context menu accepts a public single track and rejects sets and private tokens',()=>{
 const url='https://soundcloud.com/dj-north/night-drive';
 const page=doc(`<h1>Night Drive</h1><meta property="al:ios:url" content="soundcloud://tracks:987654321"><script type="application/ld+json">${JSON.stringify({'@type':'MusicRecording',name:'Night Drive',url,byArtist:{'@type':'Person',name:'DJ North'},duration:'PT3M4S'})}</script>`,url);
 assert.equal(providerFor(url),'soundcloud');
 const selection=extractTrackSelection(page,url,'https://www.soundcloud.com/dj-north/night-drive?utm_source=menu');
 assert.equal(selection.snapshot.entries.length,1);assert.equal(selection.snapshot.entries[0].providerId,'987654321');assert.equal(selection.snapshot.entries[0].durationSeconds,184);assert.equal(selection.targetUrl,url);
 assert.throws(()=>extract(doc('<h1>Set</h1>'),'https://soundcloud.com/dj-north/sets'),/public SoundCloud track page/);
 assert.throws(()=>extract(page,`${url}?secret_token=private`),/Private SoundCloud/);
 assert.throws(()=>extract(page,'https://soundcloud.com/dj-north/night-drive/similar'),/public SoundCloud/);
});
test('Beatport discards auxiliary unranked tracks and private fields',()=>{
 const s=extract(doc('<h1>House Top 2</h1><script id="__NEXT_DATA__">'+JSON.stringify({token:'secret',data:[{id:9,name:'Related',artists:[{name:'X'}]},{position:2,track:{id:12,name:'Chart',artists:[{name:'Y'}],mix_name:'Radio Edit',length_ms:180000,authorization:'secret'}}]})+'</script>'),'https://www.beatport.com/genre/house/5/top-100');
 assert.equal(s.entries.length,1);assert.equal(s.entries[0].rank,2);assert.equal(s.entries[0].version,'Radio Edit');assert.ok(!JSON.stringify(s).includes('secret'));
});
test('Beatport JSON reads nested artist credits and title fallback without inventing names',()=>{
 const data={position:1,track:{id:17,name:'',title:'Nested title',artists:[{artist:{name:'Nested artist'},role:{name:'Artist'}}]}};
 const result=extract(doc(`<h1>Afro House</h1><script id="__NEXT_DATA__">${JSON.stringify(data)}</script>`),'https://www.beatport.com/genre/house/5/top-100');
 assert.equal(result.entries.length,1);assert.equal(result.entries[0].title,'Nested title');assert.equal(result.entries[0].artist,'Nested artist');
});
test('Spotify merges virtualized rows and retains repeated occurrences',()=>{
 const make=(position,id)=>extract(doc(`<h1>My playlist</h1><p>3 songs</p><div data-testid="tracklist-row" aria-rowindex="${position}"><a href="/track/${id}">Song</a><a href="/artist/A">Artist</a><a href="/album/B">Album</a>3:10</div>`),'https://open.spotify.com/playlist/PL');
 const s=mergeSnapshots([make(1,'ABC'),make(2,'DEF'),make(3,'ABC'),make(1,'ABC')]);assert.deepEqual(s.entries.map(x=>x.position),[1,2,3]);assert.equal(s.complete,true);assert.equal(s.entries[0].rank,null);
});
test('Spotify captures optional structured artist links with rendering join phrases',()=>{
 const page=doc('<h1>Playlist</h1><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/T">Song</a><a href="/artist/A">Artist A</a><a href="/artist/B">Artist B</a></div>');
 const entry=extract(page,'https://open.spotify.com/playlist/PL').entries[0];
 assert.deepEqual(entry.artistCredits,[
  {name:'Artist A',role:'artist',providerId:'A',joinPhrase:', ',provenance:'spotifyRenderedArtistLink'},
  {name:'Artist B',role:'artist',providerId:'B',joinPhrase:'',provenance:'spotifyRenderedArtistLink'}
 ]);
});
test('Spotify converts grid row indexes to playlist positions when a header row exists',()=>{
 const page=doc(`<h1>My playlist</h1><p>2 songs</p><div role="grid"><div role="row" aria-rowindex="1"><div role="columnheader">#</div><div role="columnheader">Title</div></div><div data-testid="tracklist-row" role="row" aria-rowindex="2"><div role="gridcell">Song one</div><a href="/track/ONE">Song one</a><a href="/artist/A">Artist</a></div><div data-testid="tracklist-row" role="row" aria-rowindex="3"><div role="gridcell">Song two</div><a href="/track/TWO">Song two</a><a href="/artist/A">Artist</a></div></div>`);
 const s=extract(page,'https://open.spotify.com/playlist/PL');
 assert.deepEqual(s.entries.map(e=>e.position),[1,2]);
 assert.equal(mergeSnapshots([s]).complete,true);
});
test('Spotify recognizes singular playlist totals',()=>{
 const page=doc('<h1>One track</h1><p>1 song</p><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">Song</a><a href="/artist/A">Artist</a></div>');
 const s=extract(page,'https://open.spotify.com/playlist/PL');
 assert.equal(s.expectedTotal,1);assert.equal(mergeSnapshots([s]).complete,true);
});
test('Spotify playlist capture ignores sidebar tracks that reuse playlist positions',()=>{
 const row=(id,title)=>`<div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/${id}">${title}</a><a href="/artist/ARTIST">Artist</a></div>`;
 const page=doc(`<aside><p>20 songs</p>${row('SIDEBAR','Sidebar song')}</aside><div role="main"><h1>One song</h1><p>1 song</p>${row('PLAYLIST','Playlist song')}</div>`);
 const result=mergeSnapshots([extract(page,'https://open.spotify.com/playlist/PL')]);
 assert.deepEqual(result.entries.map(({providerId,position})=>({providerId,position})),[{providerId:'PLAYLIST',position:1}]);
 assert.equal(result.complete,true);
});
test('Spotify album captures preserve ordered tracks and apply album title and artwork',()=>{
 const page=doc('<main><h1>Night Drive</h1><p>2 songs, 7 min</p><img src="https://i.scdn.co/image/cover"><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a><a href="/artist/A">Artist</a></div><div data-testid="tracklist-row" aria-rowindex="2"><a href="/track/TWO">Second</a><a href="/artist/B">Another artist</a></div></main>');
 const s=mergeSnapshots([extract(page,'https://open.spotify.com/album/ALBUM')]);
 assert.equal(s.kind,'album');assert.equal(s.expectedTotal,2);assert.equal(s.complete,true);
 assert.deepEqual(s.entries.map(e=>e.position),[1,2]);assert.ok(s.entries.every(e=>e.album==='Night Drive'&&e.artworkUrl==='https://i.scdn.co/image/cover'));
 assert.throws(()=>extract(page,'https://open.spotify.com/album/ALBUM/extra'),/playlist or album/);
});
test('Spotify album name includes only its explicit header artist; playlist names stay as captured',()=>{
 const album=doc('<main><section data-testid="entityTitle"><h1>Night Drive</h1><a href="/artist/ALBUMARTIST">The Album Artist</a></section><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a><a href="/artist/TRACKARTIST">Featuring Guest</a></div></main>');
 const albumSnapshot=extract(album,'https://open.spotify.com/album/ALBUM');
 assert.equal(albumSnapshot.title,'The Album Artist — Night Drive');
 assert.equal(albumSnapshot.entries[0].artist,'Featuring Guest');
 const playlist=doc('<main><h1>Night Drive</h1><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a><a href="/artist/TRACKARTIST">Featuring Guest</a></div></main>');
 assert.equal(extract(playlist,'https://open.spotify.com/playlist/PLAYLIST').title,'Night Drive');
 // If Spotify provides no album-header artist, track-row metadata is not a fallback.
 assert.equal(extract(playlist,'https://open.spotify.com/album/ALBUM').title,'Night Drive');
});
test('Spotify album rows inherit only explicit album artists when track credits are absent',()=>{
 const album=doc('<main><section data-testid="entityTitle"><h1>Night Drive</h1><a href="/artist/ALBUMARTIST">The Album Artist</a></section><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a></div></main>');
 const result=extract(album,'https://open.spotify.com/album/ALBUM');
 assert.equal(result.entries.length,1);assert.equal(result.entries[0].artist,'The Album Artist');
 const playlist=doc('<main><h1>Night Drive</h1><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a></div></main>');
 assert.equal(extract(playlist,'https://open.spotify.com/playlist/PLAYLIST').entries.length,0);
});
test('Spotify compilation heading is not treated as a missing track performer',()=>{
 const album=doc('<main><section data-testid="entityTitle"><h1>Compilation</h1><a href="/artist/VARIOUS">Various Artists</a></section><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a></div></main>');
 const result=extract(album,'https://open.spotify.com/album/COMPILATION');
 assert.equal(result.title,'Compilation');
 assert.equal(result.entries.length,0);
});
test('Spotify album rows may inherit the explicit multi-artist album credit list',()=>{
 const album=doc('<main><section data-testid="entityTitle"><h1>Shared Record</h1><a href="/artist/FIRST">First Artist</a><a href="/artist/SECOND">Second Artist</a></section><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">First</a></div></main>');
 const result=extract(album,'https://open.spotify.com/album/SHARED');
 assert.equal(result.entries.length,1);
 assert.equal(result.entries[0].artist,'First Artist, Second Artist');
});
test('Spotify localized playlist and album URLs capture with stable unlocalized source URLs',()=>{
 const page=doc('<main><h1>Localized collection</h1><p>1 song</p><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/TRACK">Track</a><a href="/artist/ARTIST">Artist</a></div></main>');
 for(const [kind,url] of [['playlist','https://open.spotify.com/intl-en/playlist/PLAYLIST?si=share'],['album','https://open.spotify.com/intl-es-MX/album/ALBUM?si=share']]) {
  const snapshot=extract(page,url);
  assert.equal(snapshot.kind,kind);
  assert.equal(snapshot.sourceUrl,`https://open.spotify.com/${kind}/${kind==='playlist'?'PLAYLIST':'ALBUM'}`);
 }
});
test('Unknown total never implies complete and missing positions prevent completeness',()=>{
 const base={entries:[{position:1,providerId:'1'},{position:3,providerId:'3'}],warnings:[],expectedTotal:null};assert.equal(mergeSnapshots([base]).complete,false);assert.equal(mergeSnapshots([{...base,expectedTotal:2}]).complete,false);
});
test('Rejects unsupported origins, insecure pages and provider challenge',()=>{
 assert.equal(providerFor('https://www.beatport.com.evil.invalid/'),null);assert.throws(()=>providerFor('http://www.beatport.com/'));assert.ok(isVerification(doc('<title>Just a moment...</title>')));assert.throws(()=>extract(doc('<title>Just a moment...</title>'),'https://www.beatport.com/chart/x'));
});
test('Challenge handling recognizes provider verification text without relying on title or iframe',()=>{
 const page=doc('<main><h1>Security check</h1><p>Please verify you are human to continue.</p></main>');
 assert.ok(isVerification(page));
 assert.throws(()=>extract(page,'https://open.spotify.com/playlist/PL'),/Complete provider verification/);
});
test('Challenge detection ignores ordinary track titles containing challenge-like wording',()=>{
 const page=doc('<h1>My playlist</h1><div data-testid="tracklist-row" aria-rowindex="1"><a href="/track/ONE">Just a Moment</a><a href="/artist/A">Artist</a></div>');
 assert.equal(isVerification(page),false);
 assert.equal(extract(page,'https://open.spotify.com/playlist/PL').entries[0].title,'Just a Moment');
});
test('Spotify does not invent track position for aria row 1 when a header exists',()=>{
 const page=doc('<div role="grid"><div role="row"><div role="columnheader">Title</div></div><div data-testid="tracklist-row" role="row" aria-rowindex="1"><div role="gridcell">Song</div><a href="/track/ONE">Song</a><a href="/artist/A">Artist</a></div></div>');
 assert.equal(extract(page,'https://open.spotify.com/playlist/PL').entries.length,0);
});

test('YouTube public video import creates one complete occurrence without a signed-in account',()=>{
 const page=doc('<main><ytd-watch-metadata><h1><yt-formatted-string>Song Title</yt-formatted-string></h1></ytd-watch-metadata><div id="owner"><ytd-channel-name><a href="/@Artist">Artist Channel</a></ytd-channel-name></div><meta itemprop="duration" content="PT3M12S"><meta property="og:image" content="https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg">','https://www.youtube.com/watch?v=abcdefghijk');
 const result=mergeSnapshots([extract(page,'https://www.youtube.com/watch?v=abcdefghijk')]);
 assert.equal(providerFor('https://www.youtube.com/watch?v=abcdefghijk'),'youtube');
 assert.equal(result.provider,'youtube');assert.equal(result.kind,'playlist');assert.equal(result.complete,true);
 assert.equal(result.expectedTotal,1);assert.equal(result.entries[0].providerId,'abcdefghijk');
 assert.equal(result.entries[0].artist,'');assert.equal(result.entries[0].metadata.channelName,'Artist Channel');assert.equal(result.entries[0].title,'Song Title');
 assert.equal(result.entries[0].durationSeconds,192);assert.equal(result.entries[0].artworkUrl,'https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg');
});

test('YouTube watch extraction skips empty placeholder headings before the rendered title',()=>{
 const url='https://www.youtube.com/watch?v=Hqp8vxkPrI8';
 const page=doc('<ytd-watch-metadata><h1></h1><h1><yt-formatted-string></yt-formatted-string></h1><div id="title"><h1 class="title">BAD TIMES</h1></div><div id="owner"><ytd-channel-name><a href="/@ImaelAngel">Imael Angel</a></ytd-channel-name></div><meta itemprop="duration" content="PT2M48S"><meta property="og:image" content="https://i.ytimg.com/vi/Hqp8vxkPrI8/maxresdefault.jpg">',url);
 const result=mergeSnapshots([extract(page,url)]);
 assert.equal(result.entries[0].providerId,'Hqp8vxkPrI8');assert.equal(result.entries[0].title,'BAD TIMES');
 assert.equal(result.entries[0].artist,'');assert.equal(result.entries[0].metadata.channelName,'Imael Angel');assert.equal(result.entries[0].durationSeconds,168);
});

test('YouTube public playlist preserves ordered duplicate occurrences and honest partial capture',()=>{
 const page=doc(`<main><ytd-playlist-header-renderer><h1>Public Mix</h1><span>3 videos</span></ytd-playlist-header-renderer><ytd-playlist-video-list-renderer>
  <ytd-playlist-video-renderer><span id="index">1</span><a id="video-title" href="/watch?v=abcdefghijk">First Song</a><div id="byline-container">First Artist</div><span class="duration">3:12</span></ytd-playlist-video-renderer>
  <ytd-playlist-video-renderer><span id="index">2</span><a id="video-title" href="/watch?v=BCDEFGHIJKL">Second Song</a><div id="byline-container">Second Artist</div></ytd-playlist-video-renderer>
  <ytd-playlist-video-renderer><span id="index">3</span><a id="video-title" href="/watch?v=abcdefghijk">First Song</a><div id="byline-container">First Artist</div></ytd-playlist-video-renderer>
 </ytd-playlist-video-list-renderer></main>`,'https://www.youtube.com/playlist?list=PLabcdefghijk');
 const result=mergeSnapshots([extract(page,'https://www.youtube.com/playlist?list=PLabcdefghijk')]);
 assert.equal(result.complete,true);assert.equal(result.expectedTotal,3);
 assert.deepEqual(result.entries.map(e=>[e.position,e.providerId]),[[1,'abcdefghijk'],[2,'BCDEFGHIJKL'],[3,'abcdefghijk']]);
 assert.deepEqual(result.entries.map(e=>e.artist),['','','']);
 assert.deepEqual(result.entries.map(e=>e.metadata.channelName),['First Artist','Second Artist','First Artist']);
 assert.equal(result.entries[0].durationSeconds,192);
 const partial=mergeSnapshots([extract(page,'https://www.youtube.com/playlist?list=PLabcdefghijk')]).entries.slice(0,2);
 assert.equal(mergeSnapshots([{...extract(page,'https://www.youtube.com/playlist?list=PLabcdefghijk'),entries:partial}]).complete,false);
});

test('YouTube current lockup playlist cards use explicit list indexes and ignore unrelated cards',()=>{
 const url='https://www.youtube.com/playlist?list=PLabcdefghijk';
 const card=(id,index,title,artist)=>`<yt-lockup-view-model><a href="/watch?v=${id}&list=PLabcdefghijk&index=${index}">3:55</a><a class="ytLockupMetadataViewModelTitle" aria-label="${title} 3 minutes, 55 seconds" href="/watch?v=${id}&list=PLabcdefghijk&index=${index}">${title}</a><a href="/channel/UC${artist}">${artist}</a><div class="ytBadgeShapeText">3:55</div></yt-lockup-view-model>`;
 const page=doc(`<main><ytd-playlist-header-renderer><h1>Public Mix</h1></ytd-playlist-header-renderer><yt-page-header-view-model><div>2 videos </div></yt-page-header-view-model>${card('abcdefghijk',1,'First Song','ArtistA')}${card('abcdefghijk',2,'First Song','ArtistA')}<yt-lockup-view-model><a class="ytLockupMetadataViewModelTitle" href="/watch?v=LMNOPQRSTUV&list=OTHERLIST123&index=1">Unrelated</a></yt-lockup-view-model></main>`,url);
 const result=mergeSnapshots([extract(page,url)]);
 assert.equal(result.expectedTotal,2);assert.equal(result.complete,true);
 assert.deepEqual(result.entries.map(e=>[e.position,e.providerId,e.title,e.artist,e.metadata.channelName,e.durationSeconds]),[[1,'abcdefghijk','First Song','','ArtistA',235],[2,'abcdefghijk','First Song','','ArtistA',235]]);
});

test('YouTube keeps channel metadata separate from artist and accepts absent uploader metadata',()=>{
 assert.throws(()=>extract(doc('<h1>Channel</h1>'),'https://www.youtube.com/@Artist'),/public YouTube video or playlist/);
 assert.throws(()=>extract(doc('<h1>Song</h1>'),'https://www.youtube.com/watch?v=bad'),/public YouTube video or playlist/);
 const video=extract(doc('<h1>Song</h1>'),'https://www.youtube.com/watch?v=abcdefghijk');
 assert.equal(video.entries[0].artist,'');assert.equal(video.entries[0].metadata.channelName,'');
 const playlist=extract(doc('<main><ytd-playlist-video-renderer><span id="index">1</span><a id="video-title" href="/watch?v=abcdefghijk">Song</a></ytd-playlist-video-renderer></main>','https://www.youtube.com/playlist?list=PLabcdefghijk'),'https://www.youtube.com/playlist?list=PLabcdefghijk');
 assert.equal(playlist.entries[0].artist,'');assert.equal(playlist.entries[0].metadata.channelName,'');
});

test('A visibly empty YouTube playlist with explicit zero count is complete',()=>{
 const page=doc('<main><ytd-playlist-header-renderer><h1>Empty mix</h1><span>0 videos</span></ytd-playlist-header-renderer><p>This playlist is empty.</p></main>','https://www.youtube.com/playlist?list=PLabcdefghijk');
 const result=mergeSnapshots([extract(page,'https://www.youtube.com/playlist?list=PLabcdefghijk')]);
 assert.equal(result.complete,true);assert.equal(result.entries.length,0);assert.equal(result.expectedTotal,0);
});

test('YouTube playlist row omissions prevent completeness even when declared count matches captured rows',()=>{
 const page=doc(`<main><ytd-playlist-header-renderer><h1>Changed playlist</h1><span>2 videos</span></ytd-playlist-header-renderer><ytd-playlist-video-list-renderer>
  <ytd-playlist-video-renderer><span id="index">1</span><a id="video-title" href="/watch?v=abcdefghijk">First</a><div id="byline-container">Artist</div></ytd-playlist-video-renderer>
  <ytd-playlist-video-renderer><span id="index">2</span><a id="video-title" href="/watch?v=BCDEFGHIJKL"></a></ytd-playlist-video-renderer>
  <ytd-playlist-video-renderer><span id="index">2</span><a id="video-title" href="/watch?v=LMNOPQRSTUV">Second</a><div id="byline-container">Artist</div></ytd-playlist-video-renderer>
 </ytd-playlist-video-list-renderer></main>`,'https://www.youtube.com/playlist?list=PLabcdefghijk');
 const result=mergeSnapshots([extract(page,'https://www.youtube.com/playlist?list=PLabcdefghijk')]);
 assert.equal(result.entries.length,2);assert.equal(result.expectedTotal,2);assert.equal(result.complete,false);
 assert.ok(result.warnings.some(warning=>/rows lacked/.test(warning)));
});

const beatportUrl='https://www.beatport.com/genre/afro-house/89/top-100';
test('Beatport compact live layout reads explicit rank controls and nested mix names',()=>{
 const html=readFileSync(new URL('./fixtures/beatport-afro-house-list.html',import.meta.url),'utf8');
 // The old diagnostic sanitizer omitted buttons, including the rank control.
 assert.equal(extract(doc(html),beatportUrl).entries.length,0);
 const page=doc(html);page.querySelector('[data-testid="tracks-list-item"]').insertAdjacentHTML('afterbegin','<button>1</button><button>Play</button>');
 const s=extract(page,beatportUrl);
 assert.equal(s.entries.length,1);assert.equal(s.entries[0].rank,1);
 assert.equal(s.entries[0].title,'Jamaican (Bam Bam)');assert.equal(s.entries[0].version,'Extended Mix');
 assert.equal(s.entries[0].artist,'HUGEL, SOLTO (FR)');assert.equal(s.entries[0].label,'MoBlack Records');
 page.querySelector('button').outerHTML='<button aria-label="1"></button>';
 assert.equal(extract(page,beatportUrl).entries[0].rank,1);
});
test('Compact chart diagnostic retains numeric rank buttons without action attributes',async()=>{
 const {diagnosticSample}=await import('../parsers.js');
 const page=doc(readFileSync(new URL('./fixtures/beatport-afro-house-list.html',import.meta.url),'utf8'));
 page.querySelector('[data-testid="tracks-list-item"]').insertAdjacentHTML('afterbegin','<button onclick="secret()" data-token="secret">1</button><button>Buy now</button>');
 const d=diagnosticSample(page,beatportUrl);
 assert.match(d.sampleHtml,/<button>1<\/button>/);assert.ok(!d.sampleHtml.includes('secret'));assert.ok(!d.sampleHtml.includes('Buy now'));
 assert.equal(extract(doc(d.sampleHtml),beatportUrl).entries[0].rank,1);
});
test('Spotify live presentation row parses once and uses playlist heading over sidebar',()=>{
 const row=readFileSync(new URL('./fixtures/spotify-live-row.html',import.meta.url),'utf8');
 const s=extract(doc(`<aside><h1>Your Library</h1></aside><main><h1>Beatport Top 100 - Afro House</h1><p>96 songs</p><div role="row" aria-rowindex="2">${row}</div></main>`),'https://open.spotify.com/playlist/PL');
 assert.equal(s.title,'Beatport Top 100 - Afro House');assert.equal(s.entries.length,1);
 assert.equal(s.entries[0].position,1);assert.equal(s.entries[0].durationSeconds,156);
 // This retained live row has an img with no src/srcset/data-src. Keep the
 // track while preserving genuinely absent artwork as null.
 assert.equal(s.entries[0].artworkUrl,null);
});
test('Traxsource chart total can come from explicit provider document title',()=>{
 const s=extract(doc('<title>Afro House - TOP 100: Get Afro House Tracks on Traxsource</title><h1>AFRO HOUSE</h1>'),'https://www.traxsource.com/genre/27/afro-house/top');
 assert.equal(s.title,'AFRO HOUSE');assert.equal(s.expectedTotal,100);
 const unknown=extract(doc('<title>Afro House on Traxsource</title><h1>AFRO HOUSE</h1>'),'https://www.traxsource.com/genre/27/afro-house/top');
 assert.equal(unknown.expectedTotal,null);
});
test('Beatport rendered table reads linked artists and first-cell rank, not title-link test ID',()=>{
 const s=extract(doc(`<h1>Afro House</h1><div data-testid="tracks-table-row"><div class="cell"># 7</div><div class="cell title"><a data-testid="track-title" href="/track/recording/123"><span>Recording</span></a><a href="/artist/artist/5">Artist</a><a href="/artist/artist/5">Artist</a><span class="mix-name">Extended Mix</span></div><div class="cell label"><a href="/label/label/6">Label</a><span class="remixer">Remixer</span></div><div class="cell bpm">122 BPM</div><div class="cell key">A Minor</div><div class="cell length">6:32</div></div>`),beatportUrl);
 assert.equal(s.entries.length,1);assert.equal(s.entries[0].rank,7);assert.equal(s.entries[0].artist,'Artist');assert.equal(s.entries[0].title,'Recording');assert.equal(s.entries[0].version,'Extended Mix');assert.equal(s.entries[0].bpm,122);assert.equal(s.entries[0].label,'Label');assert.equal(s.entries[0].durationSeconds,392);assert.equal(s.expectedTotal,100);
});
test('Beatport rendered artist anchors preserve atomic punctuation, boundaries and provider IDs',()=>{
 const page=doc(`<h1>Afro House</h1><div data-testid="tracks-table-row"><div class="cell">1</div><div class="cell title"><a href="/track/song/123">Song</a><a href="/artist/earth-wind-fire/456">Earth, Wind &amp; Fire</a><a href="/artist/duo/789">Duo</a><span class="remixers"><a href="/artist/remixer/99">Remixer</a></span></div></div>`);
 const e=extract(page,'https://www.beatport.com/genre/afro-house/89/top-100').entries[0];
 assert.equal(e.artist,'Earth, Wind & Fire, Duo');
 assert.deepEqual(e.artistCredits.map(({name,providerId})=>({name,providerId})),[{name:'Earth, Wind & Fire',providerId:'456'},{name:'Duo',providerId:'789'}]);
});
test('Traxsource rendered artist anchors extract IDs from /artist/ID/slug and exclude remixers',()=>{
 const page=doc(`<h1>Top 1</h1><div class="trk-row"><span class="tnum">1</span><div class="title"><a href="/track/123/song">Song</a></div><div class="artists"><a href="/artist/42/earth-wind-fire">Earth, Wind &amp; Fire</a><a href="/artist/56/duo">Duo</a><span class="remixers"><a href="/artist/99/remixer">Remixer</a></span></div></div>`);
 const e=extract(page,'https://www.traxsource.com/genre/13/deep-house/top').entries[0];
 assert.equal(e.artist,'Earth, Wind & Fire, Duo');
 assert.deepEqual(e.artistCredits.map(({name,providerId})=>({name,providerId})),[{name:'Earth, Wind & Fire',providerId:'42'},{name:'Duo',providerId:'56'}]);
});
test('Beatport unranked recommendations never use a later BPM cell as chart rank',()=>{
 const s=extract(doc(`<h1>Afro House</h1><div data-testid="tracks-table-row"><div class="cell"><button>Play</button></div><div class="cell title"><a href="/track/recording/123">Recording</a><a href="/artist/artist/5">Artist</a></div><div class="cell bpm">122</div></div>`),beatportUrl);
 assert.equal(s.entries.length,0);
});
test('Beatport DOM membership excludes ranked JSON recommendations and enriches exact identity',()=>{
 const json={tracks:[{position:99,track:{id:123,name:'Canonical Title',artists:[{name:'Canonical Artist'}],mix_name:'Extended Mix',bpm:124}},{position:1,track:{id:999,name:'Other Chart',artists:[{name:'Other'}]}}]};
 const s=extract(doc(`<h1>Afro House</h1><script id="__NEXT_DATA__">${JSON.stringify(json)}</script><div data-testid="tracks-table-row"><span class="cell position">4</span><div class="cell title"><a href="/track/recording/123">Canonical Title Extended Mix</a><a href="/artist/artist/5">Artist</a></div></div>`),beatportUrl);
 assert.equal(s.entries.length,1);assert.equal(s.entries[0].rank,4);assert.equal(s.entries[0].title,'Canonical Title');assert.equal(s.entries[0].bpm,124);
});
test('Beatport chart labels exclude remix-credit tooltip text and prefer exact structured metadata',()=>{
 const row=(label)=>`<div data-testid="tracks-table-row">
   <span class="cell position">4</span>
   <div class="cell title"><a href="/track/recording/123">Recording</a><a href="/artist/artist/5">Artist</a></div>
   <div class="cell label"><a href="/label/imprint/6">${label}<span role="tooltip">Remixer</span></a></div>
 </div>`;
 const rendered=extract(doc(row('Imprint')),beatportUrl).entries[0];
 assert.equal(rendered.label,'Imprint');
 assert.equal(rendered.metadata.labelUrl,'https://www.beatport.com/label/imprint/6');
 const data={position:4,track:{id:123,name:'Recording',artists:[{id:5,name:'Artist'},{id:7,name:'Co-artist'}],label:{name:'Imprint'}}};
 const enriched=extract(doc(`<script id="__NEXT_DATA__">${JSON.stringify(data)}</script>${row('Wrong label')}`),beatportUrl).entries[0];
 assert.equal(enriched.label,'Imprint');
 assert.deepEqual(enriched.artistCredits.map(credit=>credit.name),['Artist','Co-artist']);
});
test('Beatport local styled rows retain explicit rank without absorbing multiple recordings',()=>{
 const s=extract(doc(`<h1>Afro House</h1><section><div class="styled-row"><span class="rank">2</span><div><a href="/track/recording/123">Recording</a><a href="/artist/artist/5">Artist</a></div></div><div class="styled-row"><span class="rank">3</span><div><a href="/track/other/124">Other</a><a href="/artist/other/6">Other artist</a></div></div></section>`),beatportUrl);
 assert.deepEqual(s.entries.map(e=>e.rank),[2,3]);
});

test('Shazam charts use explicit ranked Next data and ignore unranked recommendations',()=>{
 const page=doc(readFileSync(new URL('./fixtures/shazam-chart.html',import.meta.url),'utf8'));
 const s=extract(page,'https://www.shazam.com/charts/top-200/world');
 assert.equal(s.provider,'shazam');assert.equal(s.kind,'chart');assert.equal(s.expectedTotal,200);
 assert.deepEqual(s.entries.map(e=>[e.providerId,e.rank,e.title,e.artist]),[['12345',1,'Loser','Tame Impala']]);
 assert.throws(()=>extract(doc('<h1>Song page</h1>'),'https://www.shazam.com/song/12345/loser'),/chart page/);
});
test('Shazam JSON falls through empty primary fields to explicit alternate credits',()=>{
 const page=doc(`<main><h1>Top 200</h1><script type="application/json">${JSON.stringify({chart:{tracks:[{rank:'',position:2,track:{key:'',id:'12345',title:'',name:'Explicit title',subtitle:'',artists:[{artist:{name:'Nested artist'}}]}}]}})}</script></main>`);
 const result=extract(page,'https://www.shazam.com/charts/top-200/world');
 assert.deepEqual(result.entries.map(({providerId,title,artist,rank})=>({providerId,title,artist,rank})),[{providerId:'12345',title:'Explicit title',artist:'Nested artist',rank:2}]);
});

test('Last.fm chart keeps explicit positions and reports a partial page against the stated total',()=>{
 const page=doc(readFileSync(new URL('./fixtures/lastfm-chart.html',import.meta.url),'utf8'),'https://www.last.fm/charts');
 const s=extract(page,'https://www.last.fm/charts');
 assert.equal(s.kind,'chart');assert.equal(s.expectedTotal,200);assert.deepEqual(s.entries.map(e=>e.position),[1,2]);assert.equal(mergeSnapshots([s]).complete,false);
});

test('Last.fm user library imports only exact track rows and no inferred completeness',()=>{
 const page=doc('<main><h1>Saved tracks</h1><p>1–1 of 36 tracks</p><table><tr><td><a href="/music/Artist/_/Song">Song</a></td><td><a href="/music/Artist">Artist</a></td></tr></table></main>','https://www.last.fm/user/example/library/tracks');
 const s=extract(page,'https://www.last.fm/user/example/library/tracks');
 assert.equal(s.kind,'playlist');assert.equal(s.entries.length,1);assert.equal(s.entries[0].providerId,null);assert.equal(s.expectedTotal,36);assert.equal(mergeSnapshots([s]).complete,false);
});

test('Last.fm tag track charts capture ordered rows as charts, not genre-tagged metadata',()=>{
 const page=doc('<main><h1>Top Tracks tagged Afro House</h1><section><table><tr class="chartlist-row"><td class="chartlist-rank">1</td><td class="chartlist-name"><a href="/music/Artist/_/Song">Song</a></td><td class="chartlist-artist"><a href="/music/Artist">Artist</a></td></tr></table></section></main>','https://www.last.fm/tag/afro+house/tracks');
 const s=extract(page,'https://www.last.fm/tag/afro+house/tracks');
 assert.equal(s.kind,'chart');assert.equal(s.entries.length,1);assert.equal(s.entries[0].rank,1);assert.equal(s.entries[0].genre,null);assert.equal(s.sourceUrl,'https://www.last.fm/tag/afro+house/tracks');
});

test('Bandcamp album imports explicit TralbumData tracks; collections never convert album cards into songs',()=>{
 const page=doc(readFileSync(new URL('./fixtures/bandcamp-album.html',import.meta.url),'utf8'));
 const s=mergeSnapshots([extract(page,'https://jpegmafia.bandcamp.com/album/lp')]);
 assert.equal(s.kind,'album');assert.equal(s.title,'LP!');assert.equal(s.complete,true);assert.deepEqual(s.entries.map(e=>e.providerId),['987654','987655']);assert.deepEqual(s.entries.map(e=>e.position),[1,2]);assert.equal(s.entries[0].durationSeconds,91.5);
 assert.deepEqual(s.entries.map(e=>e.artworkUrl),['https://f4.bcbits.com/img/a.jpg','https://f4.bcbits.com/img/a.jpg']);
 const songRows=extract(doc('<h1>Mix</h1><div class="track_row_view"><img src="https://f4.bcbits.com/img/a123.jpg"><a href="/track/song">Song</a><a href="/artist">Artist</a></div><div class="track_row_view"><img srcset="https://f4.bcbits.com/img/a124_2.jpg 2x"><a href="/track/song-two">Song Two</a><a href="/artist">Artist</a></div><div class="track_row_view"><a href="/track/song-three">Song Three</a><a href="/artist">Artist</a></div><div class="track_row_view"><img src="data:image/gif;base64,AAAA"><a href="/track/song-four">Song Four</a><a href="/artist">Artist</a></div>'),'https://bandcamp.com/collection/example');
 assert.equal(songRows.kind,'playlist');assert.deepEqual(songRows.entries.map(e=>e.providerId),[null,null,null,null]);assert.match(songRows.entries[0].sourceUrl,/\/track\/song$/);assert.deepEqual(songRows.entries.map(e=>e.artworkUrl),['https://f4.bcbits.com/img/a123.jpg','https://f4.bcbits.com/img/a124_2.jpg',null,null]);
 assert.throws(()=>extract(doc('<h1>Collection</h1><a href="/album/lp">LP!</a>'),'https://bandcamp.com/collection/example'),/collections list albums, not song tracks/);
});
test('Bandcamp public single-track pages support page-context add only for their exact track',()=>{
 const url='https://artist.bandcamp.com/track/song';
 const data={artist:'Artist',album_title:'Release',trackinfo:[{track_id:77,title:'Song',title_link:'/track/song',track_num:2,duration:123}]};
 const page=doc(`<script data-tralbum>${JSON.stringify(data)}</script><h1>Song</h1>`,url);
 const selection=extractTrackSelection(page,url);
 assert.equal(selection.targetUrl,url);assert.equal(selection.snapshot.entries.length,1);assert.equal(selection.snapshot.entries[0].providerId,'77');assert.equal(selection.snapshot.entries[0].artist,'Artist');
 assert.throws(()=>extractTrackSelection(doc('<h1>Set</h1>'),'https://artist.bandcamp.com/track/not-in-metadata'),/explicit album tracklist|exact public track/);
});

test('Bandcamp mobile pages join numeric track IDs with an explicit artist for the current page',()=>{
 const base='https://dannygatton.bandcamp.com';
 const trackUrl=`${base}/track/sunnymoon-for-two`,albumUrl=`${base}/album/danny-gatton-in-concert-9-9-94`;
 const albumName='Danny Gatton In Concert 9/9/94';
 const track={id:567564088,title:'Sunnymoon For Two',title_link:'/track/sunnymoon-for-two',track_num:1};
 const artist={'@type':'MusicGroup',name:'Danny Gatton'};
 const page=(url,type)=>{
   const linked={'@type':type,'@id':`${base}/track/other`,byArtist:{name:'Different artist'}};
   const exact={'@type':type,'@id':url,name:type==='MusicAlbum'?albumName:track.title,byArtist:artist,inAlbum:{name:albumName}};
   const data={current:{title:exact.name},trackinfo:[track]};
   return doc(`<script type="application/ld+json">${JSON.stringify(linked)}</script><script type="application/ld+json">${JSON.stringify(exact)}</script><script data-tralbum>${JSON.stringify(data)}</script>`,url);
 };
 for(const [url,type] of [[trackUrl,'MusicRecording'],[albumUrl,'MusicAlbum']]){
   const result=extract(page(url,type),url);
   assert.equal(result.entries.length,1);
   const {providerId,artist:credit,album,sourceUrl}=result.entries[0];
   assert.deepEqual({providerId,credit,album,sourceUrl},{providerId:'567564088',credit:'Danny Gatton',album:albumName,sourceUrl:trackUrl});
 }
 const unrelated={'@type':'MusicRecording','@id':`${base}/track/other`,byArtist:artist};
 const uncited=doc(`<script type="application/ld+json">${JSON.stringify(unrelated)}</script><script data-tralbum>${JSON.stringify({trackinfo:[track]})}</script>`,trackUrl);
 assert.throws(()=>extract(uncited,trackUrl),/album artist metadata was unavailable/);
});

test('Bandcamp mobile track is complete without inventing rank; an unranked chart stays partial',()=>{
 const base='https://dannygatton.bandcamp.com',trackUrl=`${base}/track/sunnymoon-for-two`,albumName='Danny Gatton In Concert 9/9/94';
 const track={id:567564088,title:'Sunnymoon For Two',title_link:'/track/sunnymoon-for-two',track_num:1};
 const metadata={'@type':'MusicRecording','@id':trackUrl,name:track.title,byArtist:{'@type':'MusicGroup',name:'Danny Gatton'},inAlbum:{name:albumName}};
 const mobile=doc(`<script type="application/ld+json">${JSON.stringify(metadata)}</script><script data-tralbum>${JSON.stringify({current:{title:track.title},trackinfo:[track]})}</script>`,trackUrl);
 const trackResult=mergeSnapshots([extract(mobile,trackUrl)]);
 assert.equal(trackResult.provider,'bandcamp');assert.equal(trackResult.kind,'album');
 assert.equal(trackResult.complete,true);assert.deepEqual(trackResult.warnings,[]);
 assert.equal(trackResult.expectedTotal,1);assert.equal(trackResult.entries.length,1);
 assert.equal(trackResult.entries[0].providerId,'567564088');assert.equal(trackResult.entries[0].sourceUrl,trackUrl);
 assert.equal(trackResult.entries[0].position,1);assert.equal(trackResult.entries[0].rank,null);

 const chartPage=doc('<h1>Deep House Top 1</h1><div class="trk-row"><div class="title"><a href="/track/123/hello">Hello</a></div><div class="artists"><a>Artist</a></div></div>','https://www.traxsource.com/genre/13/deep-house/top');
 const chart=extract(chartPage,'https://www.traxsource.com/genre/13/deep-house/top-1');
 const chartResult=mergeSnapshots([chart]);
 assert.equal(chart.kind,'chart');assert.equal(chart.expectedTotal,1);assert.deepEqual(chart.entries.map(e=>[e.position,e.rank]),[[1,null]]);
 assert.equal(chartResult.complete,false);
 assert.ok(chartResult.warnings.some(warning=>/Captured 1 of 1 entries/.test(warning)));
});

test('Bandcamp Discover captures only rendered artist album URLs, not track/card text',()=>{
 const page=doc(`<main><div class="result"><a href="https://daupe.bandcamp.com/album/beemer-on-broadway?from=discover_page">Beemer on Broadway</a><a href="/track/fake-song">Song card</a></div><a href="https://bandcamp.com/album/not-an-artist-album">Bad root</a><a href="https://evil.invalid/album/no">Bad host</a></main>`, 'https://bandcamp.com/discover/hip-hop-rap');
 const result=extract(page,'https://bandcamp.com/discover/hip-hop-rap');
 assert.deepEqual(result.albumCollection.albumUrls,['https://daupe.bandcamp.com/album/beemer-on-broadway']);
 assert.equal(result.albumCollection.sourceUrl,'https://bandcamp.com/discover/hip-hop-rap');
 assert.equal(result.snapshot,undefined);
});

test('Bandcamp Alternative Discover preserves long album slugs for backend tracklist import',()=>{
 const url='https://bandcamp.com/discover/alternative';
 const slug='a-long-alternative-release-title-'.repeat(8);
 const albumUrl=`https://artist.bandcamp.com/album/${slug}`;
 const page=doc(`<main><a href="${albumUrl}?from=discover_page#tracks">Release</a></main>`,url);
 assert.ok(slug.length>100);
 assert.deepEqual(extract(page,url).albumCollection.albumUrls,[albumUrl]);
});

test('Provider matching is HTTPS and confined to explicit host families',()=>{
 assert.equal(providerFor('https://shazam.com/charts/top-200/world'),'shazam');assert.equal(providerFor('https://last.fm/charts'),'lastfm');
 assert.equal(providerFor('https://artist.bandcamp.com/album/x'),'bandcamp');assert.equal(providerFor('https://bandcamp.com.evil.invalid/'),null);
});

test('Opt-in diagnostic captures one public row and excludes secrets, scripts and form data',async()=>{
 const {diagnosticSample}=await import('../parsers.js');
 const page=doc(`<main><div data-testid="unfamiliar-row" data-token="SECRET_ATTRIBUTE"><span class="new-rank">1</span><a href="/track/song/123?token=SECRET_QUERY">Public title</a><a href="/artist/name/5">Public artist</a><input value="SECRET_FORM"><form>SECRET_FORM_TEXT</form><script>SECRET_SCRIPT</script><a href="https://evil.invalid/?SECRET_OTHER">Public action</a></div><div><a href="/track/other/456">Other title</a><a href="/artist/other/6">Other artist</a></div></main>`);
 const result=diagnosticSample(page,beatportUrl+'?token=SECRET_SOURCE');const serialized=JSON.stringify(result);
 assert.equal(result.sourcePath,'/genre/afro-house/89/top-100');assert.ok(result.sampleHtml.includes('new-rank'));assert.ok(result.sampleHtml.includes('Public title'));assert.ok(!result.sampleHtml.includes('Other title'));assert.ok(!serialized.includes('SECRET'));assert.ok(!serialized.includes('evil.invalid'));assert.ok(result.ancestors.some(a=>a.trackCount===2));
});

const liveBeatportRow=readFileSync(new URL('./fixtures/beatport-afro-house-row.html',import.meta.url),'utf8');
test('Beatport real sanitized Afro House row preserves rank, clean title, mix and combined BPM/key',()=>{
 const s=extract(doc(liveBeatportRow),beatportUrl);
 assert.equal(s.entries.length,1);assert.equal(s.entries[0].providerId,'22357262');assert.equal(s.entries[0].rank,1);assert.equal(s.entries[0].position,1);assert.equal(s.entries[0].title,'Jamaican (Bam Bam)');assert.equal(s.entries[0].version,'Extended Mix');assert.equal(s.entries[0].artist,'HUGEL, SOLTO (FR)');assert.equal(s.entries[0].label,'MoBlack Records');assert.equal(s.entries[0].bpm,122);assert.equal(s.entries[0].key,'A Major');assert.equal(s.entries[0].releaseDate,'2025-11-07');assert.equal(s.entries[0].durationSeconds,null);assert.equal(mergeSnapshots([s]).complete,false);
});
test('Beatport real row retains independent ranks when several recordings are rendered',()=>{
 const second=liveBeatportRow.replaceAll('22357262','22357263').replace('>1</div>','>2</div>');
 const s=extract(doc(liveBeatportRow+second),beatportUrl);assert.deepEqual(s.entries.map(e=>e.rank),[1,2]);assert.deepEqual(s.entries.map(e=>e.providerId),['22357262','22357263']);
});

 test('Shazam import preserves a validated printed ISRC without inventing identifiers',()=>{
  const make=isrc=>doc(`<h1>Top 200</h1><script type="application/json">${JSON.stringify({tracks:[{rank:1,key:'12345',title:'Nighttime in the Backyard',subtitle:'Lucas Santtana & Arto Lindsay',isrc}]})}</script>`);
  assert.equal(extract(make('BR-L6M-09-00003'),'https://www.shazam.com/charts/top-200/world').entries[0].isrc,'BRL6M0900003');
  assert.equal(extract(make('bad-code'),'https://www.shazam.com/charts/top-200/world').entries[0].isrc,null);
 });

test('Shazam ISRC normalization matches the shared recording fixture', () => {
 const cases = JSON.parse(readFileSync(new URL('../../docs/fixtures/isrc-normalization.json', import.meta.url), 'utf8'));
 const tracks = cases.map(({ input }, index) => ({
  rank: index + 1, key: String(1000 + index), title: `Track ${index + 1}`, subtitle: 'Fixture artist', isrc: input,
 }));
 const page = doc(`<script type="application/json">${JSON.stringify({ tracks })}</script>`);
 const result = extract(page, 'https://www.shazam.com/charts/top-200/world');
 assert.deepEqual(result.entries.map(entry => entry.isrc), cases.map(row => row.expected));
});

test('Bandcamp album retains artwork, release, page links and public credits without audio URLs',()=>{
 const url='https://artist.bandcamp.com/album/release';
 const data={artist:'Artist',album_title:'Release',art_id:12345,album_release_date:'2026-10-01',current:{about:'Album description',credits:'Recorded by Artist'},trackinfo:[{track_id:7,title:'Song',title_link:'/track/song',track_num:1,duration:123,file:{'mp3-128':'https://cdn.invalid/secret?token=private'}}]};
 const page=doc(`<script data-tralbum='${JSON.stringify(data)}'></script><a class="tag">alternative</a><div class="location">Stockholm</div>`,url);
 const entry=extract(page,url).entries[0];
 assert.equal(entry.sourceUrl,'https://artist.bandcamp.com/track/song');
 assert.equal(entry.artworkUrl,'https://f4.bcbits.com/img/a12345_10.jpg');
 assert.equal(entry.releaseDate,'2026-10-01');
 assert.equal(entry.metadata.albumUrl,url);assert.equal(entry.metadata.artistUrl,'https://artist.bandcamp.com/');
 assert.equal(entry.metadata.credits,'Recorded by Artist');assert.deepEqual(entry.metadata.tags,['alternative']);
 assert.ok(!JSON.stringify(entry).includes('private'));assert.ok(!JSON.stringify(entry).includes('mp3-128'));
});

test('Discover keeps explicit sort so top and new remain separate sources',()=>{
 const url='https://bandcamp.com/discover/alternative?sort=top&tracking=secret';
 const result=extract(doc('<main><a href="https://artist.bandcamp.com/album/release">Release</a></main>',url),url);
 assert.equal(result.albumCollection.sourceUrl,'https://bandcamp.com/discover/alternative?sort=top');
});

test('Spotify captures per-track artwork, source links and explicit unavailability',()=>{
 const url='https://open.spotify.com/playlist/test';
 const page=doc('<h1>Playlist</h1><p>1 song</p><div data-testid="tracklist-row" aria-rowindex="1" aria-disabled="true"><img src="https://i.scdn.co/image/cover"><a href="/track/0123456789ABCDEFGHIJKL">Song</a><a href="/artist/artist?si=secret">Artist</a><a href="/album/album">Album</a><div role="gridcell">3:10</div></div>',url);
 const e=extract(page,url).entries[0];assert.equal(e.artworkUrl,'https://i.scdn.co/image/cover');
 assert.equal(e.metadata.albumUrl,'https://open.spotify.com/album/album');
 assert.deepEqual(e.metadata.artistUrls,['https://open.spotify.com/artist/artist']);assert.equal(e.metadata.availability,'unavailable');
});

test('Traxsource preserves remixers separately from primary artists and retains page links',()=>{
 const url='https://www.traxsource.com/genre/13/deep-house/top';
 const page=doc('<h1>Top 1</h1><div class="trk-row"><span class="tnum">1</span><div class="title"><a href="/track/12/song">Song</a><span class="version">Remix</span></div><div class="artists"><a href="/artist/1/artist">Artist</a><span class="remixers"><a href="/artist/2/remixer">Remixer</a></span></div><a class="label" href="/label/3/label">Label</a><span class="catalog-number">CAT001</span></div>',url);
 const e=extract(page,url).entries[0];assert.equal(e.artist,'Artist');assert.deepEqual(e.metadata.remixers,['Remixer']);assert.equal(e.catalogNumber,'CAT001');
});


test('current Beatport chart fields preserve duration and exclude unranked related tracks',()=>{
 const current={track_id:19657454,track_name:'Say What (feat. Chuala)',mix_name:'feat. Chuala',track_length_ms:416500,artists:[{id:1,name:'Keinemusik'},{id:2,name:'chuala'}]};
 const page=doc('<script id="__NEXT_DATA__">'+JSON.stringify({data:[{position:7,track:current},{...current,track_id:30754798,track_name:'Related recording'}]})+'</script>');
 const result=extract(page,'https://www.beatport.com/genre/afro-house/89/top-100');
 assert.equal(result.entries.length,1);
 assert.equal(result.entries[0].providerId,'19657454');
 assert.equal(result.entries[0].durationSeconds,416.5);
 assert.equal(result.entries[0].rank,7);
});

test('public Bandcamp fan playlists expose ordered song metadata without account or stream data',()=>{
 const url='https://bandcamp.com/funkentechno/playlist/ambient-reading?from=share';
 const row={id:123,title:'Snåcko',artistName:'Jeremiah Chiu & Marta Sofia Honer',url:'https://intlanthem.bandcamp.com/track/snacko?from=playlist',duration:287,artId:456,streamUrl:'https://secret.invalid/?token=private',album:{title:'Recordings from the Åland Islands',url:'https://intlanthem.bandcamp.com/album/recordings?from=playlist'}};
 const appData={title:'ambient reading',isPrivate:false,tracklist:{itemType:'playlist',tracks:[row,row],tracksSummary:{totalCount:267},nextCursor:55}};
 const page=doc('<h1>ambient reading</h1><div id="app"></div>',url);
 page.querySelector('#app').setAttribute('data-blob',JSON.stringify({appData,pageContext:{identity:{secret:'private account'}}}));
 const result=extract(page,url);
 assert.equal(result.kind,'playlist');assert.equal(result.sourceUrl,'https://bandcamp.com/funkentechno/playlist/ambient-reading');
 assert.equal(result.complete,false);assert.equal(result.expectedTotal,267);assert.equal(result.entries.length,2);
 assert.deepEqual(result.entries.map(row=>row.position),[1,2]);assert.equal(result.entries[0].title,'Snåcko');assert.equal(result.entries[0].durationSeconds,287);
 assert.equal(result.entries[0].sourceUrl,'https://intlanthem.bandcamp.com/track/snacko');
 assert.equal(result.entries[0].metadata.albumUrl,'https://intlanthem.bandcamp.com/album/recordings');
 assert.equal(result.entries[0].artworkUrl,'https://f4.bcbits.com/img/a456_3.jpg');
 assert.doesNotMatch(JSON.stringify(result),/streamUrl|secret.invalid|private account|pageContext/);
 appData.tracklist.nextCursor=null;appData.tracklist.tracksSummary.totalCount=2;
 page.querySelector('#app').setAttribute('data-blob',JSON.stringify({appData}));assert.equal(extract(page,url).complete,true);
 appData.isPrivate=true;page.querySelector('#app').setAttribute('data-blob',JSON.stringify({appData}));assert.throws(()=>extract(page,url),/private/);
});

test('Bandcamp fan playlists never promote album links or unrelated hosts into song identities',()=>{
 const url='https://bandcamp.com/fan/playlist/reading',page=doc('<div id="app"></div>',url);
 const tracks=[{id:1,title:'Valid',artistName:'Artist',url:'https://artist.bandcamp.com/track/valid'},{id:2,title:'Album',artistName:'Artist',url:'https://artist.bandcamp.com/album/record'},{id:3,title:'Fake',artistName:'Artist',url:'https://artist.bandcamp.com.evil.test/track/fake'}];
 page.querySelector('#app').setAttribute('data-blob',JSON.stringify({appData:{title:'Reading',tracklist:{itemType:'playlist',tracks,tracksSummary:{totalCount:3},nextCursor:null}}}));
 const result=extract(page,url);assert.equal(result.entries.length,1);assert.equal(result.complete,false);assert.equal(result.expectedTotal,3);
 assert.throws(()=>extract(doc('<h1>Log in</h1>'),url),/public playlist tracklist/);
});
