#!/usr/bin/env python3
"""CI gate rife-3: native loader proves rebuilt libmpv loads
vapoursynth vf. Must NOT run inside Python: VSScript init
fails if Python already initialized in-process (real exe has
no Python). So generate+compile a tiny C loader and run it.
Layout: <root>/libmpv-2-rife.dll, dll/*.dll,
rife/vapoursynth/..., rife/ci-test.vpy"""
import os, struct, subprocess, sys, glob, shutil
root = os.path.abspath(sys.argv[1])
vs_dir = os.path.join(root, "rife", "vapoursynth")
script = os.path.join(root, "rife", "ci-test.vpy")
print("vs files:", sorted(os.listdir(vs_dir)), flush=True)
for f in sorted(os.listdir(vs_dir)):
    if f.endswith("._pth") or f=="portable.vs":
        print(f, repr(open(os.path.join(vs_dir,f),errors="replace").read()), flush=True)
sp=os.path.join(vs_dir,"Lib","site-packages")
print("site-packages:", sorted(os.listdir(sp))[:40] if os.path.isdir(sp) else "missing", flush=True)
pyexe=os.path.join(vs_dir,"python.exe")
if os.path.exists(pyexe):
    r=subprocess.run([pyexe,"-c","import sys;print(sys.path);import vapoursynth;print(vapoursynth.__file__)"],capture_output=True,text=True,timeout=30)
    print("embed import rc",r.returncode,r.stdout[-1500:],r.stderr[-1500:],flush=True)
print("vs dlls:", sorted(f for f in os.listdir(vs_dir) if f.lower().endswith(".dll")), flush=True)

def chunk(tag, data):
    return tag + struct.pack("<I", len(data)) + data + (b"\0" if len(data) % 2 else b"")
def list_chunk(kind, data):
    return chunk(b"LIST", kind + data)
W,H,FPS,N = 320,240,30,300
frame = bytes([128,128,128])*(W*H)
avih = struct.pack("<14I",1000000//FPS,len(frame)*FPS,0,0x10,N,0,1,0,W,H,0,0,0,0)
strh = b"vids"+b"DIB "+struct.pack("<IHH8I4h",0,0,0,0,1,FPS,0,N,len(frame),0xFFFFFFFF,0,0,0,W,H)
strf = struct.pack("<IiiHH",40,W,H,1,24)+b"\0"*24
hdrl = list_chunk(b"hdrl",chunk(b"avih",avih)+list_chunk(b"strl",chunk(b"strh",strh)+chunk(b"strf",strf)))
movi_data=b""; idx=b""; offset=4
for _ in range(N):
    c=chunk(b"00db",frame); idx+=b"00db"+struct.pack("<III",0x10,offset,len(frame)); movi_data+=c; offset+=len(c)
avi = chunk(b"RIFF",b"AVI "+hdrl+list_chunk(b"movi",movi_data)+chunk(b"idx1",idx))
raw = os.path.join(root,"ci-test.avi")
open(raw,"wb").write(avi)

C = r"""
#include <windows.h>
static void adddir(const char*p){wchar_t w[1024];MultiByteToWideChar(CP_ACP,0,p,-1,w,1024);AddDllDirectory(w);}
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
typedef void* (*create_fn)(void);
typedef int (*init_fn)(void*);
typedef int (*opt_fn)(void*,const char*,const char*);
typedef int (*cmd_fn)(void*,const char*);
typedef int (*setp_fn)(void*,const char*,const char*);
typedef char* (*get_fn)(void*,const char*);
typedef void (*free_fn)(void*);
static create_fn p_create; static init_fn p_init; static opt_fn p_opt;
static cmd_fn p_cmd; static get_fn p_get; static free_fn p_free;
static void* h;
static int chk(int rc,const char*w){printf("%s %s rc=%d\n",rc<0?"FAIL":"ok",w,rc);fflush(stdout);return rc<0;}
static double getd(const char*n){char*s=p_get(h,n);double v=s?atof(s):-1;if(s)p_free(s);return v;}
static int contains(const char*n,const char*sub){char*s=p_get(h,n);int r=s&&strstr(s,sub);printf("%s=%s\n",n,s?s:"(null)");fflush(stdout);if(s)p_free(s);return r;}
int main(int argc,char**argv){
 const char*root=argv[1];
 char buf[1024];
 snprintf(buf,sizeof buf,"%s\\dll",root); adddir(buf);
 snprintf(buf,sizeof buf,"%s\\rife\\vapoursynth",root); adddir(buf); SetDllDirectoryA(buf);
 snprintf(buf,sizeof buf,"%s\\rife\\vapoursynth\\vapoursynth64\\plugins",root); adddir(buf);
 snprintf(buf,sizeof buf,"%s\\libmpv-2-rife.dll",root);
 HMODULE lib=LoadLibraryExA(buf,NULL,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_DEFAULT_DIRS|LOAD_LIBRARY_SEARCH_USER_DIRS);
 if(!lib){printf("FAIL load libmpv err=%lu\n",GetLastError());return 2;}
 p_create=(create_fn)GetProcAddress(lib,"mpv_create");
 p_init=(init_fn)GetProcAddress(lib,"mpv_initialize");
 p_opt=(opt_fn)GetProcAddress(lib,"mpv_set_option_string");
 p_cmd=(cmd_fn)GetProcAddress(lib,"mpv_command_string");
 p_get=(get_fn)GetProcAddress(lib,"mpv_get_property_string");
 p_free=(free_fn)GetProcAddress(lib,"mpv_free");
 h=p_create(); if(!h){printf("FAIL create\n");return 2;}
 const char*opts[][2]={{"vo","null"},{"ao","null"},{"idle","yes"},{"keep-open","yes"},{"loop-file","inf"},{"pause","yes"},{"hwdec","no"},{"framedrop","no"}};
 for(int i=0;i<8;i++) if(chk(p_opt(h,opts[i][0],opts[i][1]),opts[i][0]))return 2;
 snprintf(buf,sizeof buf,"%s\\mpv-ci.log",root); p_opt(h,"log-file",buf); p_opt(h,"msg-level","vapoursynth=v,cplayer=info");
 if(chk(p_init(h),"initialize"))return 2;
 snprintf(buf,sizeof buf,"loadfile '%s\\ci-test.avi'",root);
 if(chk(p_cmd(h,buf),"loadfile"))return 2;
 Sleep(3000); printf("time-pos %.3f\n",getd("time-pos"));fflush(stdout);
 if(chk(p_cmd(h,"set pause no"),"unpause"))return 2;
 Sleep(1000);
 char script[1024]; snprintf(script,sizeof script,"%s\\rife\\ci-test.vpy",root);
 snprintf(buf,sizeof buf,"@rife:vapoursynth=file=%%%d%%%s",(int)strlen(script),script);
 printf("cmd %s\n",buf);fflush(stdout);
 setp_fn p_set=(setp_fn)GetProcAddress(lib,"mpv_set_property_string");
 if(chk(p_set(h,"vf",buf),"set vf property"))return 3;
 Sleep(2000);
 if(!contains("vf","vapoursynth")){printf("FAIL vf readback\n");return 3;}
 printf("ok vf readback\n");
 double a=getd("time-pos"); Sleep(3000); double b=getd("time-pos");
 printf("time-pos %.3f -> %.3f\n",a,b);fflush(stdout);
 if(!(b>a)){printf("FAIL playback did not advance\n");return 4;}
 if(chk(p_cmd(h,"vf remove @rife"),"vf remove"))return 5;
 Sleep(1000);
 if(contains("vf","vapoursynth")){printf("FAIL vf still present\n");return 5;}
 printf("CI VF TEST PASSED\n");fflush(stdout);
 return 0;
}
"""
src=os.path.join(root,"loader.c"); exe=os.path.join(root,"loader.exe")
open(src,"w").write(C)
env=dict(os.environ)
env["VSSCRIPT_PATH"]=os.path.join(vs_dir,"VSScript.dll")
env["PYTHONHOME"]=vs_dir
env["PYTHONPATH"]=os.pathsep.join([vs_dir,os.path.join(vs_dir,"vapoursynth64"),os.path.join(vs_dir,"Lib","site-packages")])
env["PATH"]=vs_dir+os.pathsep+env.get("PATH","")
cc=None
for name in ("gcc","cc","clang"):
    cc=shutil.which(name)
    if cc: break
if not cc:
    for pat in (r"C:\mingw64\bin\gcc.exe",r"C:\msys64\mingw64\bin\gcc.exe"):
        if os.path.exists(pat): cc=pat;break
print("compiler:",cc,flush=True)
if not cc:
    print("FAIL no C compiler found"); sys.exit(2)
r=subprocess.run([cc,"-O1","-o",exe,src],capture_output=True,text=True)
print(r.stdout[-2000:],r.stderr[-2000:],flush=True)
if r.returncode: sys.exit(2)
try:
    r=subprocess.run([exe,root],env=env,timeout=70)
    print("loader rc",r.returncode,flush=True)
    if r.returncode:
        log=os.path.join(root,"mpv-ci.log")
        if os.path.exists(log):
            lines=[l for l in open(log,errors="replace").read().splitlines() if "EOF" not in l]
            print("\n".join(lines[-60:]).encode("ascii","replace").decode())
    sys.exit(r.returncode)
except subprocess.TimeoutExpired:
    print("FAIL loader timeout")
    log=os.path.join(root,"mpv-ci.log")
    if os.path.exists(log):
        lines=[l for l in open(log,errors="replace").read().splitlines() if "EOF" not in l]
        print("\n".join(lines[-60:]).encode("ascii","replace").decode())
    sys.exit(2)
