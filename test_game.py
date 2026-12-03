import json, time
from playwright.sync_api import sync_playwright

with open('qwen minecraft.html') as f:
    html = f.read()
html = html.replace("var urls=[\n    'https://cdnjs.cloudflare.com/ajax/libs/three.js/r128/three.min.js',",
                    "var urls=['three.min.js',\n    'https://cdnjs.cloudflare.com/ajax/libs/three.js/r128/three.min.js',")
with open('test_local.html','w') as f:
    f.write(html)

logs, errors = [], []
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    pg.on('console', lambda m: logs.append((m.type, m.text)))
    pg.on('pageerror', lambda e: errors.append(str(e)))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_timeout(4000)
    # title screen should be visible
    print('TITLE VISIBLE:', pg.evaluate("!document.getElementById('screen-title').classList.contains('hidden')"))
    # enter world with fixed seed
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    pg.wait_for_timeout(9000)  # let chunks stream in
    st = pg.evaluate("""(() => {
      const R_ = window.R, W_ = window.W;
      const out = {state: G.state, chunks: W_.chunks.size, meshes: 0, matO: !!R_.matO, matC: !!R_.matC};
      // sample a solid block at surface near player
      const x=Math.floor(PL.pos.x), z=Math.floor(PL.pos.z);
      out.ground = getBlock(x, Math.max(0,Math.floor(PL.pos.y)-1), z);
      return out;
    })()""")
    print('STATE:', st)
    # read pixels from the WebGL canvas
    px = pg.evaluate("""(() => {
      const c=document.getElementById('gl');
      const g=c.getContext('webgl')||c.getContext('experimental-webgl');
      const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);
      g.readPixels(0,0,w,hh,g.RGBA,g.UNSIGNED_BYTE,buf);
      // count distinct-ish colors & non-background pixels in center region
      const cx0=Math.floor(w*0.35),cx1=Math.floor(w*0.65),cy0=Math.floor(hh*0.35),cy1=Math.floor(hh*0.65);
      const freq={};let n=0;
      for(let y=cy0;y<cy1;y++)for(let x=cx0;x<cx1;x++){const i=(y*w+x)*4;
        if(buf[i+3]===0)continue;n++;
        const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
      const top=Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,8);
      return {n, distinct:Object.keys(freq).length, top};
    })()""")
    print('CENTER PIXELS:', json.dumps(px))
    pg.screenshot(path='shot_world.png')
    # fps probe
    fps = pg.evaluate("""new Promise(res=>{let n=0;const t0=performance.now();
      function f(){n++;if(performance.now()-t0<2000)requestAnimationFrame(f);else res(n/((performance.now()-t0)/1000));}
      requestAnimationFrame(f);})""")
    print('FPS (swiftshader):', round(fps,1))
    b.close()

print('--- PAGE ERRORS ---')
for e in errors[:10]: print(e)
print('--- WARN/ERR LOGS ---')
for t,m in logs:
    if t in ('error','warning'): print(t.upper(),':',m[:200])
