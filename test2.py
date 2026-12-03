import json
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]
    pg.on('pageerror', lambda e: errs.append(str(e)[:300]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=20000)
    print('TITLE VISIBLE:', pg.evaluate("!document.getElementById('screen-title').classList.contains('hidden')"))
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    pg.wait_for_function("G.state==='playing'", timeout=60000)
    pg.wait_for_timeout(15000)  # let chunks stream + mesh
    st = pg.evaluate("""(() => {
      const out={chunks:W.chunks.size, meshes:0, tris:R.renderer.info.render.triangles, calls:R.renderer.info.render.calls};
      for(const ch of W.chunks.values())out.meshes+=Object.keys(ch.meshes).length;
      return out;})()""")
    print('WORLD:', st)
    px = pg.evaluate("""(() => {
      const c=document.getElementById('gl');
      const g=c.getContext('webgl2')||c.getContext('webgl');
      const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);
      g.readPixels(0,0,w,hh,g.RGBA,g.UNSIGNED_BYTE,buf);
      const cx0=Math.floor(w*0.3),cx1=Math.floor(w*0.7),cy0=Math.floor(hh*0.55),cy1=Math.floor(hh*0.9); // lower-center: ground view
      const freq={};let n=0;
      for(let y=cy0;y<cy1;y+=3)for(let x=cx0;x<cx1;x+=3){const i=(y*w+x)*4;n++;
        const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
      const top=Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,6);
      return {n,distinct:Object.keys(freq).length,top};})()""")
    print('GROUND PIXELS:', json.dumps(px))
    pg.screenshot(path='shot_world.png')
    fps = pg.evaluate("""new Promise(res=>{let n=0;const t0=performance.now();
      function f(){n++;if(performance.now()-t0<3000)requestAnimationFrame(f);else res(n/((performance.now()-t0)/1000));}
      requestAnimationFrame(f);})""")
    print('FPS(swiftshader):', round(fps,1))
    print('PAGEERRORS:', errs[:5])
    b.close()
