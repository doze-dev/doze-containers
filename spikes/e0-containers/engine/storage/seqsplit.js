const fs=require('fs');const dir=process.argv[2];const n=+process.argv[3]||5;const ms=t=>Number(process.hrtime.bigint()-t)/1e6;
const mi=()=>{const m=fs.readFileSync('/proc/meminfo','utf8');const g=k=>+(m.match(new RegExp('^'+k+':\\s+(\\d+)','m'))[1])>>10;return `dirty ${g('Dirty')} wb ${g('Writeback')}`};
const st=()=>fs.readFileSync('/sys/block/vda/stat','utf8').trim().split(/\s+/).map(Number);
const b=Buffer.alloc(1<<20,7);
for(let k=0;k<n;k++){const f=dir+'/big.bin';const s0=st();let t=process.hrtime.bigint();const fd=fs.openSync(f,'w');for(let i=0;i<1024;i++)fs.writeSync(fd,b);const w=ms(t);const m1=mi();const s1=st();let t2=process.hrtime.bigint();fs.fsyncSync(fd);const s=ms(t2);const s2=st();fs.closeSync(fd);
 fs.rmSync(f);
 console.log(`write ${w.toFixed(0)} [${m1}, wrote ${((s1[6]-s0[6])/2048).toFixed(0)}MB in ${s1[4]-s0[4]} req, flushes ${s1[15]-s0[15]}] fsync ${s.toFixed(0)} [wrote ${((s2[6]-s1[6])/2048).toFixed(0)}MB ${s2[4]-s1[4]} req, wticks ${s2[7]-s1[7]}, flushes ${s2[15]-s1[15]} ${s2[16]-s1[16]}ms]`)}
