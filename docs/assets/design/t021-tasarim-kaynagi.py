import json,datetime
BG='#111318';S1='#1A1D24';S2='#232730';BD='#2C313C';TX='#ECEEF2';MU='#A3ABBA';AC='#34C77B';ACT='#07140D';RED='#F0616D';BLUE='#7FB2FF'
FONT="'Segoe UI', system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
def ico(d,c=TX,s=20,w=1.8): return f'<svg aria-hidden="true" width="{s}" height="{s}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="{w}" stroke-linecap="round" stroke-linejoin="round">{d}</svg>'
I={'phone':'<path d="M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2z"/>',
'send':'<path d="M21 3 10 14"/><path d="m21 3-7 18-4-7-7-4 18-7z"/>',
'inbox':'<path d="M3 13h5l1.5 3h5L16 13h5"/><path d="M5 5h14l2 8v6H3v-6l2-8z"/>',
'lock':'<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
'home':'<path d="M4 11 12 4l8 7"/><path d="M6 10v9h12v-9"/>',
'globe':'<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a14 14 0 0 1 0 18a14 14 0 0 1 0-18z"/>',
'mic':'<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18v3"/>',
'head':'<path d="M4 14v-2a8 8 0 0 1 16 0v2"/><rect x="3" y="14" width="4" height="6" rx="1.5"/><rect x="17" y="14" width="4" height="6" rx="1.5"/>',
'x':'<path d="M6 6l12 12"/><path d="M18 6 6 18"/>','back':'<path d="M15 5l-7 7 7 7"/>','chev':'<path d="M9 5l7 7-7 7"/>','down':'<path d="M6 9l6 6 6-6"/>',
'key':'<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M11 10h.01M15 10h.01M8 14h8"/>',
'wave':'<path d="M4 12v0M8 8v8M12 5v14M16 8v8M20 12v0"/>'}
def page(title,w,h,body):
    return f'''<!doctype html>
<html lang="tr">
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
a{{color:{BLUE}}}a:hover{{color:#A9CBFF}}
button{{font:inherit;cursor:pointer}}
</style>
</helmet>
<div style="width: {w}px; height: {h}px; box-sizing: border-box; background: {BG}; color: {TX}; font-family: {FONT}; font-size: 15px; line-height: 1.45; display: flex; flex-direction: column">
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
def tab(label,on):
    st=f'background: {S2}; color: {TX}; font-weight: 600' if on else f'background: transparent; color: {MU}'
    return f'<button style="{st}; border: 0; border-radius: 8px; padding: 0 16px; height: 36px; min-width: 44px">{label}</button>'
def header(active):
    return f'''<div style="display: flex; align-items: center; gap: 10px; padding: 14px 20px; border-bottom: 1px solid {BD}">
<div style="width: 30px; height: 30px; border-radius: 9px; background: {AC}; display: flex; align-items: center; justify-content: center">{ico(I['wave'],ACT,18,2.2)}</div>
<div style="font-size: 17px; font-weight: 600; letter-spacing: 0.1px">SefaVoice</div>
<div style="flex-grow: 1"></div>
<div style="display: flex; gap: 4px; background: {S1}; border: 1px solid {BD}; border-radius: 11px; padding: 3px">{tab('Görüşme',active==0)}{tab('Ayarlar',active==1)}</div>
</div>'''
def footer(): return f'''<div style="display: flex; align-items: center; justify-content: center; gap: 8px; padding: 14px 20px; border-top: 1px solid {BD}; color: {MU}; font-size: 13px">{ico(I['lock'],MU,15)}<span>Sunucu yok · Hesap yok · Uçtan uca şifreli</span></div>'''
def choice(icon,title,sub,primary=False):
    bg,bd,ic,ibg=(('#17281F',AC,AC,'#1F3A2B') if primary else (S1,BD,TX,S2))
    return f'''<button style="display: flex; align-items: center; gap: 14px; width: 100%; text-align: left; background: {bg}; border: 1px solid {bd}; border-radius: 14px; padding: 16px; color: {TX}">
<div style="width: 44px; height: 44px; border-radius: 12px; background: {ibg}; display: flex; align-items: center; justify-content: center; flex-shrink: 0">{ico(I[icon],ic,22)}</div>
<div style="flex-grow: 1"><div style="font-size: 16px; font-weight: 600">{title}</div><div style="color: {MU}; font-size: 13.5px">{sub}</div></div>
{ico(I['chev'],MU,18)}
</button>'''
def btn(label,kind='primary',icon=None,grow=True):
    st={'primary':f'background: {AC}; color: {ACT}; border: 0; font-weight: 600','ghost':f'background: {S2}; color: {TX}; border: 1px solid {BD}','danger':f'background: {RED}; color: #1A0508; border: 0; font-weight: 600','dangerghost':f'background: transparent; color: #FF8A94; border: 1px solid #6B2A32'}[kind]
    ic={'primary':ACT,'ghost':TX,'danger':'#1A0508','dangerghost':'#FF8A94'}[kind]
    g='flex: 1 1 0; ' if grow else ''
    return f'<button style="{g}{st}; height: 48px; border-radius: 12px; padding: 0 18px; display: flex; align-items: center; justify-content: center; gap: 9px; font-size: 15px">{ico(I[icon],ic,18,2) if icon else ""}<span>{label}</span></button>'
def meter(pct):
    return f'''<div style="display: flex; align-items: center; gap: 12px">{ico(I['mic'],MU,18)}<div style="flex-grow: 1; height: 8px; border-radius: 4px; background: {S2}; overflow: hidden"><div style="width: {pct}%; height: 8px; background: {AC}; border-radius: 4px"></div></div><span style="color: {MU}; font-size: 13px; width: 64px; text-align: right">Mikrofon</span></div>'''
def toggle(on):
    return f'<div style="width: 44px; height: 26px; border-radius: 13px; background: {AC if on else "#3A404D"}; padding: 3px; box-sizing: border-box; flex-shrink: 0; display: flex; justify-content: {"flex-end" if on else "flex-start"}"><div style="width: 20px; height: 20px; border-radius: 10px; background: #FFFFFF"></div></div>'
def card(inner,pad=16): return f'<div style="background: {S1}; border: 1px solid {BD}; border-radius: 14px; padding: {pad}px; display: flex; flex-direction: column; gap: 12px">{inner}</div>'
def avatar(sz=56,ring=None):
    r=f'box-shadow: 0 0 0 6px {ring}; ' if ring else ''
    return f'<div style="{r}width: {sz}px; height: {sz}px; border-radius: {sz//2}px; background: #2B3A55; color: #CFE0FF; display: flex; align-items: center; justify-content: center; font-size: {int(sz*0.4)}px; font-weight: 600; flex-shrink: 0">K</div>'
def pill(text,color=AC): return f'<div style="display: inline-flex; align-items: center; gap: 8px; background: {S1}; border: 1px solid {BD}; border-radius: 999px; padding: 6px 12px; font-size: 13.5px"><div style="width: 8px; height: 8px; border-radius: 4px; background: {color}"></div><span>{text}</span></div>'
P={}
# 1 first start
P['Main.dc.html']=('İlk açılış — eşleşme',680,header(0)+f'''<div style="flex-grow: 1; padding: 28px 28px 20px; display: flex; flex-direction: column; gap: 22px">
<div style="display: flex; flex-direction: column; gap: 6px"><h1 style="margin: 0; font-size: 26px; font-weight: 600; letter-spacing: -0.2px">Kardeşinle eşleş</h1><p style="margin: 0; color: {MU}">Biriniz davet eder, diğeri daveti kullanır. Bunu yalnız bir kez yaparsınız.</p></div>
<div style="display: flex; flex-direction: column; gap: 12px">{choice('send','Davet edeceğim','Kodu ben oluşturur, kardeşime gönderirim',True)}{choice('inbox','Bana davet geldi','Kardeşimin gönderdiği kodu kullanırım')}</div>
<a href="#" style="font-size: 14.5px; text-decoration: none; min-height: 44px; display: flex; align-items: center">Zaten eşleştik, kardeşimi ara</a>
</div>'''+footer())
# 2 wizard
P['Wizard.dc.html']=('Sihirbaz — aynı ev mi?',680,header(0)+f'''<div style="flex-grow: 1; padding: 20px 28px; display: flex; flex-direction: column; gap: 22px">
<a href="#" style="display: flex; align-items: center; gap: 6px; text-decoration: none; font-size: 14.5px; min-height: 44px; width: 80px">{ico(I['back'],BLUE,16,2)}<span>Geri</span></a>
<div style="display: flex; flex-direction: column; gap: 6px"><h1 style="margin: 0; font-size: 26px; font-weight: 600; letter-spacing: -0.2px">Aynı evde misiniz, ayrı evlerde mi?</h1><p style="margin: 0; color: {MU}">Buna göre en kolay bağlanma yolunu seçeceğiz.</p></div>
<div style="display: flex; flex-direction: column; gap: 12px">{choice('home','Aynı evdeyiz','Aynı modem ya da aynı Wi‑Fi')}{choice('globe','Ayrı evlerdeyiz','Farklı internet bağlantıları')}</div>
</div>'''+footer())
# 3 paired idle
P['Ready.dc.html']=('Eşleşmiş — aramaya hazır',680,header(0)+f'''<div style="flex-grow: 1; padding: 24px 28px; display: flex; flex-direction: column; gap: 16px">
{card(f'<div style="display: flex; align-items: center; gap: 14px">{avatar()}<div style="flex-grow: 1"><div style="font-size: 18px; font-weight: 600">Kardeşin</div><div style="color: {MU}; font-size: 13.5px">Eşleştiniz · kod gerekmez</div></div>{pill("Hazır bekleniyor")}</div>'+btn('Ara','primary','phone',False),18)}
{card(f'<div style="display: flex; align-items: center; gap: 14px"><div style="flex-grow: 1"><div style="font-weight: 600">Hazır bekle</div><div style="color: {MU}; font-size: 13.5px">Kardeşin arayınca çalar; sen kabul etmeden ses başlamaz.</div></div>{toggle(True)}</div>')}
{card(meter(38)+f'<div style="color: {MU}; font-size: 13.5px">Konuş: çubuk oynuyorsa mikrofonun çalışıyor.</div>')}
</div>'''+footer())
# 4 incoming
P['Incoming.dc.html']=('Gelen arama',680,header(0)+f'''<div style="flex-grow: 1; padding: 28px; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 22px; text-align: center">
{avatar(104,'#1F3A2B')}
<div style="display: flex; flex-direction: column; gap: 6px"><h1 style="margin: 0; font-size: 28px; font-weight: 600">Kardeşin arıyor</h1><p style="margin: 0; color: {MU}">Kabul etmeden ses başlamaz.</p></div>
<div style="display: flex; gap: 12px; width: 100%; max-width: 420px">{btn('Reddet','dangerghost','x')}{btn('Kabul et','primary','phone')}</div>
</div>'''+footer())
# 5 in call
def bigbtn(icon,label,kind='ghost'):
    bg,c,bd=(S2,TX,BD) if kind=='ghost' else (RED,'#1A0508',RED)
    return f'<button style="flex: 1 1 0; background: {bg}; color: {c}; border: 1px solid {bd}; border-radius: 14px; height: 84px; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px; font-size: 13.5px; font-weight: {600 if kind!="ghost" else 400}">{ico(I[icon],c,22)}<span>{label}</span></button>'
P['InCall.dc.html']=('Görüşme sırasında',680,header(0)+f'''<div style="flex-grow: 1; padding: 24px 28px; display: flex; flex-direction: column; gap: 16px">
<div style="background: {S1}; border: 1px solid {BD}; border-radius: 14px; padding: 26px 18px; display: flex; flex-direction: column; align-items: center; gap: 12px; text-align: center">
{avatar(72,'#1F3A2B')}
<div style="font-size: 15px; color: {MU}">Kardeşinle görüşmedesin</div>
<div style="font-size: 44px; font-weight: 600; letter-spacing: -0.5px; line-height: 1; font-variant-numeric: tabular-nums">12:48</div>
{pill("Bağlantı: İyi")}
</div>
{card(meter(62))}
<div style="display: flex; gap: 12px">{bigbtn('mic','Mikrofonu kapat')}{bigbtn('head','Sesi kapat')}{bigbtn('x','Görüşmeyi bitir','danger')}</div>
<div style="display: flex; align-items: center; justify-content: center; gap: 8px; color: {MU}; font-size: 13.5px">{ico(I['key'],MU,16)}<span>Bas-konuş kapalı · mikrofonun sürekli açık</span></div>
</div>'''+footer())
# 6 settings
def select(label,val): return f'<div style="display: flex; align-items: center; gap: 12px"><label style="width: 130px; color: {MU}; font-size: 14px">{label}</label><div style="flex-grow: 1; height: 44px; box-sizing: border-box; background: {S2}; border: 1px solid {BD}; border-radius: 10px; padding: 0 12px; display: flex; align-items: center; justify-content: space-between"><span>{val}</span>{ico(I["down"],MU,16,2)}</div></div>'
def radio(title,sub,on):
    bd,bg=(AC,'#17281F') if on else (BD,'transparent')
    dot=f'<div style="width: 18px; height: 18px; border-radius: 9px; border: 2px solid {AC if on else "#5A6272"}; box-sizing: border-box; display: flex; align-items: center; justify-content: center; flex-shrink: 0; margin-top: 2px">{f"<div style=\"width: 8px; height: 8px; border-radius: 4px; background: {AC}\"></div>" if on else ""}</div>'
    return f'<div style="display: flex; gap: 12px; border: 1px solid {bd}; background: {bg}; border-radius: 12px; padding: 12px 14px">{dot}<div><div style="font-weight: 600">{title}</div><div style="color: {MU}; font-size: 13.5px">{sub}</div></div></div>'
def keyrow(label): return f'<div style="display: flex; align-items: center; gap: 12px; min-height: 44px"><div style="flex-grow: 1">{label}</div><div style="color: {MU}; font-size: 13.5px; background: {S2}; border: 1px dashed #4A5160; border-radius: 8px; padding: 5px 10px">atanmadı</div><button style="background: {S2}; color: {TX}; border: 1px solid {BD}; border-radius: 10px; height: 44px; padding: 0 14px">Tuş ata</button></div>'
def sec(t): return f'<h2 style="margin: 6px 0 0; font-size: 13px; font-weight: 600; letter-spacing: 0.6px; text-transform: uppercase; color: {MU}">{t}</h2>'
P['Settings.dc.html']=('Ayarlar',1180,header(1)+f'''<div style="flex-grow: 1; padding: 20px 28px 28px; display: flex; flex-direction: column; gap: 12px">
{sec('Ses cihazları')}
{card(select('Mikrofon','Windows varsayılanı (önerilen)')+select('Kulaklık / hoparlör','Windows varsayılanı (önerilen)')+f'<div style="display: flex; gap: 10px">{btn("Cihazları listele","ghost",None,False)}{btn("Mikrofonu test et","ghost","mic",False)}</div>')}
{sec('Giden ses kalitesi')}
<div style="display: flex; flex-direction: column; gap: 8px">{radio('Ham','Sesin hiç işlenmeden gider.',False)}{radio('Hafif · önerilen','Fan, uğultu ve oda gürültüsünü azaltır.',True)}{radio('Güçlü','Konuşmadığın anlarda klavye ve fare sesini de kısar.',False)}</div>
{sec('Bas-konuş ve kısayollar')}
{card(f'<div style="display: flex; align-items: center; gap: 14px"><div style="flex-grow: 1"><div style="font-weight: 600">Bas-konuş</div><div style="color: {MU}; font-size: 13.5px">Yalnız tuşa basılıyken konuşursun.</div></div>{toggle(False)}</div><div style="height: 1px; background: {BD}"></div>'+keyrow('Bas-konuş tuşu')+keyrow('Mikrofonu kapat / aç')+keyrow('Sesi kapat / aç'))}
{sec('Genel')}
{card(f'<div style="display: flex; align-items: center; gap: 12px"><div style="flex-grow: 1">Dil / Language</div><div style="display: flex; gap: 4px; background: {S2}; border: 1px solid {BD}; border-radius: 10px; padding: 3px"><div style="padding: 7px 12px; color: {MU}; font-size: 14px">Otomatik</div><div style="padding: 7px 12px; border-radius: 7px; background: #3A404D; font-size: 14px; font-weight: 600">Türkçe</div><div style="padding: 7px 12px; color: {MU}; font-size: 14px">English</div></div></div><div style="display: flex; align-items: center; gap: 14px; min-height: 44px"><div style="flex-grow: 1">Kapatınca tepsiye küçült</div>{toggle(False)}</div>')}
<div style="display: flex; align-items: center; gap: 8px; color: {MU}; min-height: 44px">{ico(I['chev'],MU,16,2)}<span>Gelişmiş</span></div>
</div>''')
order=list(P)
boards={};x=0;y=0
pos={'Main.dc.html':(0,0),'Wizard.dc.html':(680,0),'Ready.dc.html':(1360,0),'Incoming.dc.html':(0,800),'InCall.dc.html':(680,800),'Settings.dc.html':(1360,800)}
for n,(t,h,b) in P.items():
    open('project/'+n,'w',encoding='utf-8').write(page(t,600,h,b))
    boards[n]={'x':pos[n][0],'y':pos[n][1],'w':600,'h':h,'title':t}
cj={"v":3,"createdOnFiles":{"v":1,"at":datetime.datetime.utcnow().strftime('%Y-%m-%dT%H:%M:%SZ')},"title":"SefaVoice arayüz tasarımı","launch":{"view":"canvas"},"pages":[],"boards":boards,"order":order,
 "notes":{"t1":{"x":0,"y":-300,"text":"SefaVoice — yeni arayüz","kind":"title1","maxW":1960}},"designSystems":[]}
json.dump(cj,open('project/canvas.json','w',encoding='utf-8'),ensure_ascii=False,indent=1)
for n in P: print(n,len(open('project/'+n).read()))
