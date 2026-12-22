// Node 22. Replay the UI lock on an ideal song clock at 5ms resolution.
import fs from "node:fs";
import * as tracker from "../../src/lib/tempo-lock.ts";
const rows = path => fs.readFileSync(path,"utf8").trim().split("\n").map(JSON.parse);
const refs = new Map(rows(process.argv[2]).map(r=>[r.id,r]));
const stats = {};
const lead=Number(process.argv[5]??0); // physical device delay in ms
const wrap = x => x-Math.round(x);
const quant = (a,q) => a.slice().sort((x,y)=>x-y)[Math.floor(q*a.length)];
let cost=0,seconds=0;
for (const {id,grid,duration,polls,cost:c} of rows(process.argv[3])) {
  const {beats,offset,group,hold}=refs.get(id);
  cost+=c; seconds+=duration;
  if (hold!==Number(process.argv[4])) continue;
  const lock=new tracker.TempoLock();
  const display=tracker.LivePhaseClock && new tracker.LivePhaseClock();
  let live=null;
  const pulses=[];
  let first=duration, jumps=0, prev;
  for(let t=0;t<duration*1000;t+=5){
    const end=t+lead;
    if(end && !(end%6000)){
      live=lock.feed(polls[end/6000-1],end);
      if(live) first=Math.min(first,t/1000);
    }
    if(!live) continue;
    const raw=(t-live.anchorMs)*live.bpm/60000;
    const pos=display?display.at(t,live.anchorMs,live.bpm):raw;
    if(prev!=null){
      const step=wrap(pos-prev);
      if(Math.abs(step)>.12) jumps++;
      if(pos-Math.floor(pos)<step) pulses.push(t/1000);
    }else if(Math.abs(wrap(pos))<1e-8)pulses.push(t/1000);
    prev=pos;
  }
  for(const [mode,pred,delay] of [['live',pulses,first],['grid',grid??[],grid?0:duration]]){
    for(const shift of group==='Beatles'?[null,offset]:[null]){
      const key=mode+' '+group+(shift===null?'':' aligned');
      const s=stats[key]??={n:0,seconds:0,delay:0,jumps:0,hits:0,total:0,err:[],off:0,exact:0,oct:0,count:0};
      s.n++;s.seconds+=duration;s.delay+=delay;s.jumps+=mode==='live'?jumps:0;
      const ref=beats.map(x=>x+shift).filter(x=>x>=0&&x<duration);
      s.total+=ref.length+pred.length;
      let j=0;
      for(const p of pred){
        while(j<ref.length && ref[j]<p-.07)j++;
        if(j<ref.length&&ref[j]<=p+.07){s.hits++;j++}
      }
      // Compare phase and local tempo on a uniform clock within annotated intervals.
      for(let t=ref[0],i=1,k=1;t<ref.at(-1);t+=.02){
        while(ref[i]<=t)i++;
        s.count++;
        if(t<delay||pred.length<2)continue;
        while(k<pred.length-1&&pred[k]<=t)k++;
        const period=ref[i]-ref[i-1], observed=pred[k]-pred[k-1];
        const e=wrap((t-ref[i])/period-(t-pred[k])/observed);
        s.err.push(e*period*1000);
        s.off+=Math.abs(e)>.4;
        const ratio=period/observed;
        s.exact+=Math.abs(ratio-1)<.04;
        s.oct+=[.5,1,2].some(m=>Math.abs(ratio/m-1)<.04);
      }
    }
  }
}
console.log('live cost %',100*cost/seconds);
console.log('mode group n F med p90 bias(mean) off% jumps/min delay silent% exact octave');
for(const [key,s] of Object.entries(stats)){
 const a=s.err.map(Math.abs);
 console.log(key,s.n,...[200*s.hits/s.total,quant(a,.5),quant(a,.9),s.err.reduce((a,b)=>a+b,0)/a.length,100*s.off/a.length,60*s.jumps/s.seconds,s.delay/s.n,100*s.delay/s.seconds,100*s.exact/s.count,100*s.oct/s.count].map(x=>x?.toFixed(1)));
}
