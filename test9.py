import json
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]; pg.on('pageerror', lambda e: errs.append(str(e)[:300]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=60000)
    pg.wait_for_function("!document.getElementById('screen-title').classList.contains('hidden')", timeout=120000)
    # 1) atlas sanity: canvas size, POT, per-tile opaque fraction from the actual canvas
    atlas = pg.evaluate("""(() => {const a=ART.atlas,x=a.getContext('2d');
      const pot=v=>(v&v-1)===0&&v>0; let bad=[];
      for(let i=0;i<TILE_COUNT;i++){const col=i%ART.grid,row=(i/ART.grid)|0;
        const d=x.getImageData(col*16,row*16,16,16).data;let op=0;
        for(let j=3;j<d.length;j+=4)if(d[j]>127)op++;
        if(op<100)bad.push(i+':'+op);}
      return{w:a.width,h:a.height,pot:pot(a.width)&&pot(a.height),grid:ART.grid,badTiles:bad};})()""")
    print('ATLAS:', json.dumps(atlas))
    # 2) UV mapping sanity: every tile's UV rect must lie inside its own slot
    uv = pg.evaluate("""(() => {const g=ART.grid,aw=ART.aw,ts=16*aw/(g*16);let out=[];
      for(let i=0;i<TILE_COUNT;i++){const u=tileUV(i);
        const c0=Math.floor(u[0]*aw/16),c1=Math.floor((u[2]*aw-0.001)/16),r0=Math.floor((1-u[3])*aw/16),r1=Math.floor((1-u[1])*aw/16-0.001);
        if(c0!==i%g||c1!==i%g||r0!==(i/g|0)||r1!==(i/g|0))out.push(i+'->'+[c0,r0,c1,r1]);}
      return out;})()""")
    print('UV BAD:', json.dumps(uv))
    # 3) enter world, then measure real FPS + verify terrain pixels with a fresh context
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    pg.wait_for_function("G.state==='playing'", timeout=180000)
    pg.wait_for_timeout(10000)
    fps = pg.evaluate("""(() => new Promise(res => {let n=0;const t0=performance.now();
      function cb(){n++;if(performance.now()-t0<3000)requestAnimationFrame(cb);else res(Math.round(n/((performance.now()-t0)/1000)));}
      requestAnimationFrame(cb);}))()""")
    print('FPS(swiftshader):', fps)
    px = pg.evaluate("""(() => {const c=document.getElementById('gl');
      const gl=c.getContext('webgl2',{preserveDrawingBuffer:true})||c.getContext('webgl',{preserveDrawingBuffer:true});
      const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);gl.readPixels(0,0,w,hh,gl.RGBA,gl.UNSIGNED_BYTE,buf);
      const freq={};let n=0;
      for(let y=(hh*0.55)|0;y<(hh*0.9);y+=3)for(let x=(w*0.3)|0;x<(w*0.7);x+=3){const i=(y*w+x)*4;n++;
        const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
      return{n,distinct:Object.keys(freq).length,top:Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,6)};})()""")
    print('GAME readPixels:', json.dumps(px))
    pg.screenshot(path='shot_game2.png')
    print('ERRS:', errs[:2])
    b.close()
