from PIL import Image
for f in ['shot_title.png','shot_game.png']:
    im = Image.open('/workspace/'+f).convert('RGB')
    w,h = im.size
    crop = im.crop((int(w*0.25), int(h*0.45), int(w*0.75), int(h*0.95)))
    px = list(crop.getdata())[::37]  # subsample so getcolors can't blow up
    from collections import Counter
    c = Counter(px)
    print(f, im.size, 'sampled:', len(px), 'distinct:', len(c), 'top:', c.most_common(6))
