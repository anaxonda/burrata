import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync,writeFileSync} from 'node:fs';
import {JSDOM} from 'jsdom';
import {extract,mergeSnapshots} from '../parsers.js';

// One snapshot per supported site, produced by the real parsers (the same code runs in
// Firefox for Android). The committed JSON is what crates/burrata-daemon/tests/web.rs feeds to
// the shared import host, so a parser change that the host would refuse fails there.
const doc=(html,url)=>new JSDOM(html,{url}).window.document;
const fixture=name=>readFileSync(new URL(`./fixtures/${name}`,import.meta.url),'utf8');
const sc='https://soundcloud.com/dj-north/night-drive';
const watch='<main><ytd-watch-metadata><h1><yt-formatted-string>Song Title</yt-formatted-string></h1></ytd-watch-metadata><div id="owner"><ytd-channel-name><a href="/@Artist">Artist Channel</a></ytd-channel-name></div><meta itemprop="duration" content="PT3M12S"><meta property="og:image" content="https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg">';
const ytPlaylist='<main><ytd-playlist-header-renderer><h1>Public Mix</h1><span>2 videos</span></ytd-playlist-header-renderer><ytd-playlist-video-list-renderer><ytd-playlist-video-renderer><span id="index">1</span><a id="video-title" href="/watch?v=abcdefghijk">First Song</a><div id="byline-container">First Artist</div><span class="duration">3:12</span></ytd-playlist-video-renderer><ytd-playlist-video-renderer><span id="index">2</span><a id="video-title" href="/watch?v=BCDEFGHIJKL">Second Song</a><div id="byline-container">Second Artist</div></ytd-playlist-video-renderer></ytd-playlist-video-list-renderer></main>';
const spotifyRow=(n,id)=>`<div data-testid="tracklist-row" aria-rowindex="${n}"><a href="/track/${id}">Song ${n}</a><a href="/artist/0123456789ABCDEFGHIJKM">Artist</a><a href="/album/0123456789ABCDEFGHIJKN">Album</a>3:10</div>`;
const bandcampData={artist:'Artist',album_title:'Release',trackinfo:[{track_id:77,title:'Song',title_link:'/track/song',track_num:2,duration:123}]};
// One entry per supported site and page type, keyed "site-pagetype".
const sites={
  'beatport-chart':()=>[fixture('beatport-afro-house-row.html'),'https://www.beatport.com/genre/afro-house/89/top-100'],
  'beatport-track':()=>[`<main><h1>Night Drive</h1><script type="application/ld+json">${JSON.stringify({'@type':'MusicRecording',name:'Night Drive',url:'https://www.beatport.com/track/night-drive/456',byArtist:{'@type':'MusicGroup',name:'DJ North'}})}</script></main>`,'https://www.beatport.com/track/night-drive/456'],
  'traxsource-chart':()=>['<h1>Deep House Top 100</h1><div class="trk-row"><span class="tnum">8</span><div class="title"><a href="/track/123/hello">Hello</a><span class="version">Extended Mix</span> (6:32)</div><div class="artists"><a>Artist</a></div><div class="label">Label</div></div>','https://www.traxsource.com/genre/13/deep-house/top'],
  'traxsource-track':()=>['<main><h1>Long Road</h1><a href="/artist/42/Elena">Elena</a><span class="version">Extended Mix</span><span class="track-length">6:12</span></main>','https://www.traxsource.com/track/123/long-road'],
  'spotify-playlist':()=>[`<h1>My playlist</h1><p>2 songs</p>${spotifyRow(1,'0123456789ABCDEFGHIJKL')}${spotifyRow(2,'0123456789ABCDEFGHIJKO')}`,'https://open.spotify.com/playlist/0123456789ABCDEFGHIJKL'],
  'spotify-album':()=>[`<main><h1>Night Drive</h1><p>2 songs, 7 min</p><img src="https://i.scdn.co/image/cover">${spotifyRow(1,'0123456789ABCDEFGHIJKL')}${spotifyRow(2,'0123456789ABCDEFGHIJKO')}</main>`,'https://open.spotify.com/album/0123456789ABCDEFGHIJKN'],
  'youtube-video':()=>[watch,'https://www.youtube.com/watch?v=abcdefghijk'],
  'youtube-playlist':()=>[ytPlaylist,'https://www.youtube.com/playlist?list=PLabcdefghijklmnop'],
  'youtubemusic-video':()=>[watch,'https://music.youtube.com/watch?v=abcdefghijk'],
  'youtubemusic-playlist':()=>[ytPlaylist,'https://music.youtube.com/playlist?list=PLabcdefghijklmnop'],
  'shazam-chart':()=>[fixture('shazam-chart.html'),'https://www.shazam.com/charts/top-200/world'],
  'lastfm-chart':()=>[fixture('lastfm-chart.html'),'https://www.last.fm/charts'],
  'lastfm-library':()=>['<main><h1>Saved tracks</h1><p>1–1 of 36 tracks</p><table><tr><td><a href="/music/Artist/_/Song">Song</a></td><td><a href="/music/Artist">Artist</a></td></tr></table></main>','https://www.last.fm/user/example/library/tracks'],
  'lastfm-tag':()=>['<main><h1>Top Tracks tagged Afro House</h1><section><table><tr class="chartlist-row"><td class="chartlist-rank">1</td><td class="chartlist-name"><a href="/music/Artist/_/Song">Song</a></td><td class="chartlist-artist"><a href="/music/Artist">Artist</a></td></tr></table></section></main>','https://www.last.fm/tag/afro+house/tracks'],
  'soundcloud-track':()=>[`<h1>Night Drive</h1><meta property="al:ios:url" content="soundcloud://tracks:987654321"><script type="application/ld+json">${JSON.stringify({'@type':'MusicRecording',name:'Night Drive',url:sc,byArtist:{'@type':'Person',name:'DJ North'},duration:'PT3M4S'})}</script>`,sc],
  'bandcamp-album':()=>[fixture('bandcamp-album.html'),'https://jpegmafia.bandcamp.com/album/lp'],
  'bandcamp-track':()=>[`<script data-tralbum>${JSON.stringify(bandcampData)}</script><h1>Song</h1>`,'https://artist.bandcamp.com/track/song'],
  'bandcamp-collection':()=>['<h1>Mix</h1><div class="track_row_view"><img src="https://f4.bcbits.com/img/a123.jpg"><a href="/track/song">Song</a><a href="/artist">Artist</a></div><div class="track_row_view"><img srcset="https://f4.bcbits.com/img/a124_2.jpg 2x"><a href="/track/song-two">Song Two</a><a href="/artist">Artist</a></div>','https://bandcamp.com/collection/example'],
};
for(const [site,make] of Object.entries(sites)){
  test(`${site} parser snapshot matches the committed host fixture`,()=>{
    const [html,url]=make();
    const snapshot=JSON.parse(JSON.stringify(mergeSnapshots([extract(doc(html,url),url)])));
    snapshot.capturedAt='2026-12-13T12:00:00Z';
    assert.ok(snapshot.entries.length>0,`${site} produced no entries`);
    const path=new URL(`../../crates/burrata-daemon/tests/fixtures/browser_snapshots/${site}.json`,import.meta.url);
    const text=`${JSON.stringify(snapshot,null,2)}\n`;
    if(process.env.UPDATE_HOST_SNAPSHOTS)writeFileSync(path,text);
    assert.equal(readFileSync(path,'utf8'),text,`${site}.json is stale; run UPDATE_HOST_SNAPSHOTS=1 npm run test:extension`);
  });
}
