import json
FONT="-apple-system, BlinkMacSystemFont, 'SF Pro Text', 'Segoe UI Variable Text', 'Segoe UI', system-ui, 'Helvetica Neue', Arial, sans-serif"
LIGHT=dict(bg='#F2F2F7',card='#FFFFFF',tx='#1C1C1E',mu='#636366',sep='#E3E3E8',blue='#0A66E0',green='#1B873A',red='#D92D2A',fill='#E9E9EE',sel='#FFFFFF',
 glass='rgba(255,255,255,0.58)',gbd='rgba(255,255,255,0.85)',gsh='0 10px 30px rgba(20,30,60,0.14), inset 0 1px 0 rgba(255,255,255,0.95)',
 wash='radial-gradient(520px 260px at 12% -8%, rgba(88,160,255,0.30), rgba(88,160,255,0) 70%), radial-gradient(460px 240px at 96% 0%, rgba(72,200,140,0.24), rgba(72,200,140,0) 70%)',
 washb='radial-gradient(560px 300px at 50% 112%, rgba(88,160,255,0.26), rgba(88,160,255,0) 70%)',av='linear-gradient(180deg, #B8C0CC, #8B95A5)',track='#E3E3E8',knobsh='0 1px 3px rgba(0,0,0,0.25)',off='#D1D1D6')
DARK=dict(bg='#000000',card='#1C1C1E',tx='#F5F5F7',mu='#A1A1A8',sep='#2E2E33',blue='#4C9BFF',green='#2FB65A',red='#FF5A52',fill='#2C2C2E',sel='#636366',
 glass='rgba(60,60,67,0.50)',gbd='rgba(255,255,255,0.16)',gsh='0 10px 30px rgba(0,0,0,0.5), inset 0 1px 0 rgba(255,255,255,0.14)',
 wash='radial-gradient(520px 260px at 12% -8%, rgba(60,120,255,0.34), rgba(60,120,255,0) 70%), radial-gradient(460px 240px at 96% 0%, rgba(40,180,120,0.26), rgba(40,180,120,0) 70%)',
 washb='radial-gradient(560px 300px at 50% 112%, rgba(60,120,255,0.30), rgba(60,120,255,0) 70%)',av='linear-gradient(180deg, #6E7582, #4A505B)',track='#2C2C2E',knobsh='0 1px 3px rgba(0,0,0,0.5)',off='#39393D')
def ico(d,c,s=20,w=1.8,fill='none'): return f'<svg aria-hidden="true" width="{s}" height="{s}" viewBox="0 0 24 24" fill="{fill}" stroke="{c}" stroke-width="{w}" stroke-linecap="round" stroke-linejoin="round">{d}</svg>'
I={'phone':'<path d="M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2z"/>',
'phonedown':'<path d="M3 14c5-5 13-5 18 0l-2 3-4-1.5v-3a10 10 0 0 0-6 0v3L5 17l-2-3z"/>',
'send':'<path d="M21 3 10 14"/><path d="m21 3-7 18-4-7-7-4 18-7z"/>','inbox':'<path d="M3 13h5l1.5 3h5L16 13h5"/><path d="M5 5h14l2 8v6H3v-6l2-8z"/>',
'lock':'<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>','home':'<path d="M4 11 12 4l8 7"/><path d="M6 10v9h12v-9"/>',
'globe':'<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a14 14 0 0 1 0 18a14 14 0 0 1 0-18z"/>',
'mic':'<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18v3"/>',
'head':'<path d="M4 14v-2a8 8 0 0 1 16 0v2"/><rect x="3" y="14" width="4" height="6" rx="1.5"/><rect x="17" y="14" width="4" height="6" rx="1.5"/>',
'back':'<path d="M15 5l-7 7 7 7"/>','chev':'<path d="M9 5l7 7-7 7"/>','updown':'<path d="M8 9l4-4 4 4"/><path d="M8 15l4 4 4-4"/>','check':'<path d="M5 12.5l4.5 4.5L19 7.5"/>',
'key':'<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M11 10h.01M15 10h.01M8 14h8"/>',
'person':'<circle cx="12" cy="8.5" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>'}
def page(T,title,w,h,body,lang='tr'):
    return f'''<!doctype html>
<html lang="{lang}">
<head>
<meta charset="utf-8">
<title>{title}</title>
<script src="./support.js"></script>
</head>
<body>
<x-dc>
<helmet>
<style>
body{{margin:0}}
a{{color:{T['blue']}}}a:hover{{color:{T['blue']}}}
button{{font:inherit;cursor:pointer}}
</style>
</helmet>
<div style="position: relative; width: {w}px; height: {h}px; box-sizing: border-box; background: {T['bg']}; color: {T['tx']}; font-family: {FONT}; font-size: 15px; line-height: 1.4; display: flex; flex-direction: column; overflow: hidden">
<div aria-hidden="true" style="position: absolute; inset: 0; background: {T['wash']}"></div>
{body}
</div>
</x-dc>
<script type="text/x-dc" data-dc-script data-props='{{"$preview":{{"width":{w},"height":{h}}}}}'>
class Component extends DCLogic {{
renderVals() {{
return {{}};
}}
}}
</script>
</body>
</html>
'''
def glass(T,inner,extra=''): return f'<div style="background: {T["glass"]}; -webkit-backdrop-filter: blur(24px) saturate(180%); backdrop-filter: blur(24px) saturate(180%); border: 1px solid {T["gbd"]}; box-shadow: {T["gsh"]}; {extra}">{inner}</div>'
def topbar(T,active):
    def seg(l,on):
        st=f'background: {T["sel"]}; color: {T["tx"]}; font-weight: 600; box-shadow: 0 1px 4px rgba(0,0,0,0.14)' if on else f'background: transparent; color: {T["mu"]}'
        return f'<button style="{st}; border: 0; border-radius: 18px; height: 36px; padding: 0 22px; min-width: 104px; font-size: 14px">{l}</button>'
    return f'<div style="position: relative; display: flex; justify-content: center; padding: 14px 20px 6px">{glass(T,seg("Görüşme",active==0)+seg("Ayarlar",active==1),"border-radius: 23px; padding: 4px; display: flex; gap: 2px")}</div>'
def foot(T): return f'<div style="position: relative; display: flex; align-items: center; justify-content: center; gap: 7px; padding: 12px 20px 16px; color: {T["mu"]}; font-size: 12.5px">{ico(I["lock"],T["mu"],14)}<span>Sunucu yok · Hesap yok · Uçtan uca şifreli</span></div>'
def badge(icon,color): return f'<div style="width: 32px; height: 32px; border-radius: 8px; background: {color}; display: flex; align-items: center; justify-content: center; flex-shrink: 0">{ico(I[icon],"#FFFFFF",18,2)}</div>'
def group(T,rows):
    out=[]
    for i,r in enumerate(rows):
        sep=f'border-top: 1px solid {T["sep"]}; ' if i else ''
        out.append(f'<div style="{sep}margin-left: 16px; padding: 12px 16px 12px 0; display: flex; align-items: center; gap: 12px; min-height: 28px">{r}</div>')
    return f'<div style="background: {T["card"]}; border-radius: 16px; overflow: hidden; box-shadow: 0 1px 2px rgba(0,0,0,0.04)">{"".join(out)}</div>'
def navrow(T,icon,color,title,sub): return f'{badge(icon,color)}<div style="flex-grow: 1"><div style="font-size: 16px; font-weight: 600">{title}</div><div style="color: {T["mu"]}; font-size: 13px">{sub}</div></div>{ico(I["chev"],T["mu"],16,2)}'
def toggle(T,on): return f'<div style="width: 50px; height: 30px; border-radius: 15px; background: {T["green"] if on else T["off"]}; padding: 2px; box-sizing: border-box; flex-shrink: 0; display: flex; justify-content: {"flex-end" if on else "flex-start"}"><div style="width: 26px; height: 26px; border-radius: 13px; background: #FFFFFF; box-shadow: {T["knobsh"]}"></div></div>'
def capsule(T,label,color,icon=None,h=50): return f'<button style="width: 100%; height: {h}px; border: 0; border-radius: {h//2}px; background: {color}; color: #FFFFFF; font-size: 16px; font-weight: 600; display: flex; align-items: center; justify-content: center; gap: 9px">{ico(I[icon],"#FFFFFF",19,2) if icon else ""}<span>{label}</span></button>'
def avatar(T,sz): return f'<div style="width: {sz}px; height: {sz}px; border-radius: {sz//2}px; background: {T["av"]}; display: flex; align-items: center; justify-content: center; flex-shrink: 0">{ico(I["person"],"#FFFFFF",int(sz*0.5),1.8)}</div>'
def meter(T,pct): return f'{ico(I["mic"],T["mu"],18)}<div style="flex-grow: 1; height: 6px; border-radius: 3px; background: {T["track"]}; overflow: hidden"><div style="width: {pct}%; height: 6px; background: {T["green"]}; border-radius: 3px"></div></div>'
def h1(t): return f'<h1 style="margin: 0; font-size: 28px; font-weight: 700; letter-spacing: -0.4px; line-height: 1.15">{t}</h1>'
def note(T,t): return f'<p style="margin: 0; padding: 0 16px; color: {T["mu"]}; font-size: 13px">{t}</p>'
def wrap(inner,gap=16,pad='18px 24px 8px',extra=''): return f'<div style="position: relative; flex-grow: 1; padding: {pad}; display: flex; flex-direction: column; gap: {gap}px; {extra}">{inner}</div>'
def circle(T,icon,label,kind='glass',sz=64):
    if kind=='glass': b=glass(T,ico(I[icon],T['tx'],int(sz*0.38),1.9),f'width: {sz}px; height: {sz}px; border-radius: {sz//2}px; box-sizing: border-box; display: flex; align-items: center; justify-content: center')
    else:
        col=T['red'] if kind=='red' else T['green']
        b=f'<div style="width: {sz}px; height: {sz}px; border-radius: {sz//2}px; background: {col}; display: flex; align-items: center; justify-content: center; box-shadow: 0 8px 20px rgba(0,0,0,0.18)">{ico(I[icon],"#FFFFFF",int(sz*0.42),2)}</div>'
    return f'<button aria-label="{label}" style="background: transparent; border: 0; padding: 0; color: {T["tx"]}; display: flex; flex-direction: column; align-items: center; gap: 8px; width: 104px; font-size: 12.5px">{b}<span>{label}</span></button>'
def main(T): return topbar(T,0)+wrap(f'''<div style="display: flex; flex-direction: column; gap: 6px; padding: 8px 4px 0">{h1("Kardeşinle eşleş")}<p style="margin: 0; color: {T["mu"]}; font-size: 15px">Biriniz davet eder, diğeri daveti kullanır. Bunu yalnız bir kez yaparsınız.</p></div>
{group(T,[navrow(T,'send',T['green'],'Davet edeceğim','Kodu ben oluşturur, kardeşime gönderirim'),navrow(T,'inbox',T['blue'],'Bana davet geldi','Kardeşimin gönderdiği kodu kullanırım')])}
<a href="#" style="font-size: 15px; text-decoration: none; min-height: 44px; display: flex; align-items: center; padding: 0 16px">Zaten eşleştik, kardeşimi ara</a>''')+foot(T)
def wizard(T): return topbar(T,0)+wrap(f'''<a href="#" style="display: flex; align-items: center; gap: 4px; text-decoration: none; font-size: 15px; min-height: 44px; width: 90px">{ico(I['back'],T['blue'],18,2.2)}<span>Geri</span></a>
<div style="display: flex; flex-direction: column; gap: 6px; padding: 0 4px">{h1("Aynı evde misiniz, ayrı evlerde mi?")}<p style="margin: 0; color: {T["mu"]}; font-size: 15px">Buna göre en kolay bağlanma yolunu seçeceğiz.</p></div>
{group(T,[navrow(T,'home','#E5821A','Aynı evdeyiz','Aynı modem ya da aynı Wi‑Fi'),navrow(T,'globe',T['blue'],'Ayrı evlerdeyiz','Farklı internet bağlantıları')])}''',16,'6px 24px 8px')+foot(T)
def ready(T): return topbar(T,0)+wrap(f'''<div style="background: {T["card"]}; border-radius: 20px; padding: 22px 20px 20px; display: flex; flex-direction: column; align-items: center; gap: 12px; text-align: center; box-shadow: 0 1px 2px rgba(0,0,0,0.04)">
{avatar(T,84)}
<div><div style="font-size: 22px; font-weight: 700; letter-spacing: -0.2px">Kardeşin</div><div style="color: {T["mu"]}; font-size: 14px">Eşleştiniz · kod gerekmez</div></div>
{capsule(T,'Ara',T['green'],'phone')}
</div>
<div style="display: flex; flex-direction: column; gap: 7px">{group(T,[f'<div style="flex-grow: 1; font-size: 16px">Hazır bekle</div>{toggle(T,True)}',meter(T,38)+f'<span style="color: {T["mu"]}; font-size: 13px">Mikrofon</span>'])}{note(T,'Hazır beklerken kardeşin arayınca çalar; sen kabul etmeden ses başlamaz.')}</div>''')+foot(T)
def incoming(T): return topbar(T,0)+wrap(f'''{avatar(T,120)}
<div style="display: flex; flex-direction: column; gap: 4px"><div style="font-size: 30px; font-weight: 700; letter-spacing: -0.4px">Kardeşin</div><div style="color: {T["mu"]}; font-size: 16px">SefaVoice sesli arama…</div></div>
<div style="flex-grow: 1"></div>
<div style="display: flex; justify-content: center; gap: 72px">{circle(T,'phonedown','Reddet','red',72)}{circle(T,'phone','Kabul et','green',72)}</div>
<div style="color: {T["mu"]}; font-size: 13px">Kabul etmeden ses başlamaz.</div>''',18,'44px 24px 14px','align-items: center; text-align: center')+foot(T)
def incall(T): return f'<div aria-hidden="true" style="position: absolute; inset: 0; background: {T["washb"]}"></div>'+topbar(T,0)+wrap(f'''{avatar(T,112)}
<div style="display: flex; flex-direction: column; gap: 4px; align-items: center"><div style="font-size: 28px; font-weight: 700; letter-spacing: -0.4px">Kardeşin</div><div style="font-size: 17px; color: {T["mu"]}; font-variant-numeric: tabular-nums">12:48</div>
<div style="display: inline-flex; align-items: center; gap: 7px; font-size: 13px; color: {T["mu"]}; margin-top: 4px"><div style="width: 8px; height: 8px; border-radius: 4px; background: {T["green"]}"></div><span>Bağlantı iyi</span></div></div>
<div style="display: flex; align-items: center; gap: 10px; width: 260px">{meter(T,62)}</div>
<div style="flex-grow: 1"></div>
{glass(T,circle(T,'mic','Mikrofonu kapat','glass',60)+circle(T,'head','Sesi kapat','glass',60)+circle(T,'phonedown','Bitir','red',60),'border-radius: 36px; padding: 16px 14px 12px; display: flex; gap: 6px')}
<div style="display: flex; align-items: center; gap: 7px; color: {T["mu"]}; font-size: 13px">{ico(I['key'],T['mu'],15)}<span>Bas-konuş kapalı · mikrofonun sürekli açık</span></div>''',16,'30px 24px 12px','align-items: center; text-align: center')+foot(T)
def settings(T):
    def hdr(t): return f'<h2 style="margin: 8px 0 0; padding: 0 16px; font-size: 13px; font-weight: 600; color: {T["mu"]}">{t}</h2>'
    def pop(l,v): return f'<div style="flex-grow: 1; font-size: 16px">{l}</div><div style="display: flex; align-items: center; gap: 4px; color: {T["mu"]}; font-size: 15px"><span>{v}</span>{ico(I["updown"],T["mu"],15,2)}</div>'
    def opt(t,s,on): return f'<div style="flex-grow: 1"><div style="font-size: 16px">{t}</div><div style="color: {T["mu"]}; font-size: 13px">{s}</div></div>'+(ico(I['check'],T['blue'],20,2.4) if on else '<div style="width: 20px"></div>')
    def key(l): return f'<div style="flex-grow: 1; font-size: 16px">{l}</div><span style="color: {T["mu"]}; font-size: 15px">Atanmadı</span><button style="background: {T["fill"]}; color: {T["blue"]}; border: 0; border-radius: 16px; height: 32px; padding: 0 14px; font-size: 14px; font-weight: 600">Tuş ata</button>'
    def gbtn(l): return f'<button style="background: transparent; border: 0; color: {T["blue"]}; font-size: 16px; padding: 0; min-height: 28px">{l}</button>'
    segs=''.join(f'<div style="padding: 5px 12px; border-radius: 7px; font-size: 13px; {("background: "+T["sel"]+"; font-weight: 600; box-shadow: 0 1px 3px rgba(0,0,0,0.14)") if on else ("color: "+T["tx"])}">{l}</div>' for l,on in (('Otomatik',0),('Türkçe',1),('English',0)))
    return topbar(T,1)+wrap(f'''<div style="padding: 4px 4px 0">{h1("Ayarlar")}</div>
{hdr('Ses cihazları')}
{group(T,[pop('Mikrofon','Windows varsayılanı'),pop('Kulaklık / hoparlör','Windows varsayılanı'),gbtn('Cihazları listele'),gbtn('Mikrofonu test et')])}
{hdr('Giden ses kalitesi')}
<div style="display: flex; flex-direction: column; gap: 7px">{group(T,[opt('Ham','Sesin hiç işlenmeden gider.',0),opt('Hafif','Fan, uğultu ve oda gürültüsünü azaltır. Önerilen.',1),opt('Güçlü','Konuşmadığın anlarda klavye ve fare sesini de kısar.',0)])}</div>
{hdr('Bas-konuş ve kısayollar')}
<div style="display: flex; flex-direction: column; gap: 7px">{group(T,[f'<div style="flex-grow: 1; font-size: 16px">Bas-konuş</div>{toggle(T,False)}',key('Bas-konuş tuşu'),key('Mikrofonu kapat / aç'),key('Sesi kapat / aç')])}{note(T,'Bas-konuş açıkken yalnız tuşa basılıyken konuşursun.')}</div>
{hdr('Genel')}
{group(T,[f'<div style="flex-grow: 1; font-size: 16px">Dil</div><div style="display: flex; background: {T["fill"]}; border-radius: 9px; padding: 2px">{segs}</div>',f'<div style="flex-grow: 1; font-size: 16px">Kapatınca tepsiye küçült</div>{toggle(T,False)}',f'<div style="flex-grow: 1; font-size: 16px">Gelişmiş</div>{ico(I["chev"],T["mu"],16,2)}'])}''',10,'6px 24px 24px')
B=[('Main.dc.html','İlk açılış — eşleşme',680,main(LIGHT),0,0),('Wizard.dc.html','Sihirbaz — aynı ev mi?',680,wizard(LIGHT),680,0),('Ready.dc.html','Eşleşmiş — aramaya hazır',680,ready(LIGHT),1360,0),
('Incoming.dc.html','Gelen arama',680,incoming(LIGHT),0,800),('InCall.dc.html','Görüşme sırasında',680,incall(LIGHT),680,800),('Settings.dc.html','Ayarlar',1240,settings(LIGHT),1360,800),
('ReadyDark.dc.html','Koyu görünüm — aramaya hazır',680,ready(DARK),0,1600),('InCallDark.dc.html','Koyu görünüm — görüşme',680,incall(DARK),680,1600)]
cj=json.load(open('project/canvas.json'));cj['boards']={};cj['order']=[]
for n,t,h,b,x,y in B:
    open('project/'+n,'w',encoding='utf-8').write(page(LIGHT if 'Dark' not in n else DARK,t,600,h,b))
    cj['boards'][n]={'x':x,'y':y,'w':600,'h':h,'title':t};cj['order'].append(n)
cj['notes']['t1']['text']='SefaVoice — Apple tarzı arayüz (onay için)'
json.dump(cj,open('project/canvas.json','w',encoding='utf-8'),ensure_ascii=False,indent=1)
print([ (n,len(open('project/'+n).read())) for n,*_ in B])
