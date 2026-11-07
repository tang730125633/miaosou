"""Embed the checked-in multi-resolution ICO without executing the target."""
import ctypes,struct,sys,pathlib
from ctypes import wintypes
exe=pathlib.Path(sys.argv[1]).resolve();ico=pathlib.Path(__file__).resolve().parent.parent/'assets'/'ZelFind.ico'
data=ico.read_bytes();reserved,kind,count=struct.unpack_from('<HHH',data)
assert reserved==0 and kind==1 and 1<=count<=32
parts=[];group=bytearray(struct.pack('<HHH',0,1,count))
for i in range(count):
 w,h,colors,r,planes,bits,size,offset=struct.unpack_from('<BBBBHHII',data,6+16*i)
 assert offset+size<=len(data) and size>0
 parts.append(data[offset:offset+size]);group+=struct.pack('<BBBBHHIH',w,h,colors,r,planes,bits,size,i+1)
k=ctypes.WinDLL('kernel32',use_last_error=True)
k.BeginUpdateResourceW.argtypes=[wintypes.LPCWSTR,wintypes.BOOL];k.BeginUpdateResourceW.restype=wintypes.HANDLE
k.UpdateResourceW.argtypes=[wintypes.HANDLE,ctypes.c_void_p,ctypes.c_void_p,wintypes.WORD,ctypes.c_void_p,wintypes.DWORD];k.UpdateResourceW.restype=wintypes.BOOL
k.EndUpdateResourceW.argtypes=[wintypes.HANDLE,wintypes.BOOL];k.EndUpdateResourceW.restype=wintypes.BOOL
handle=k.BeginUpdateResourceW(str(exe),False)
if not handle:raise ctypes.WinError(ctypes.get_last_error())
try:
 for i,part in enumerate(parts,1):
  buffer=ctypes.create_string_buffer(part)
  if not k.UpdateResourceW(handle,3,i,0,buffer,len(part)):raise ctypes.WinError(ctypes.get_last_error())
 buffer=ctypes.create_string_buffer(bytes(group))
 if not k.UpdateResourceW(handle,14,1,0,buffer,len(group)):raise ctypes.WinError(ctypes.get_last_error())
except BaseException:
 k.EndUpdateResourceW(handle,True);raise
if not k.EndUpdateResourceW(handle,False):raise ctypes.WinError(ctypes.get_last_error())
# Verify the actual packaged bytes, not merely the source .ico.
k.LoadLibraryExW.argtypes=[wintypes.LPCWSTR,wintypes.HANDLE,wintypes.DWORD];k.LoadLibraryExW.restype=wintypes.HANDLE
k.FindResourceW.argtypes=[wintypes.HANDLE,ctypes.c_void_p,ctypes.c_void_p];k.FindResourceW.restype=wintypes.HANDLE
k.LoadResource.argtypes=[wintypes.HANDLE,wintypes.HANDLE];k.LoadResource.restype=wintypes.HANDLE
k.LockResource.argtypes=[wintypes.HANDLE];k.LockResource.restype=ctypes.c_void_p
k.SizeofResource.argtypes=[wintypes.HANDLE,wintypes.HANDLE];k.SizeofResource.restype=wintypes.DWORD
k.FreeLibrary.argtypes=[wintypes.HANDLE]
module=k.LoadLibraryExW(str(exe),None,2)
if not module:raise ctypes.WinError(ctypes.get_last_error())
try:
 for typ,ident,expected in [(14,1,bytes(group))]+[(3,i,p)for i,p in enumerate(parts,1)]:
  ref=k.FindResourceW(module,ident,typ);assert ref,'missing icon resource'
  payload=k.LockResource(k.LoadResource(module,ref));actual=ctypes.string_at(payload,k.SizeofResource(module,ref));assert actual==expected,'resource mismatch'
finally:k.FreeLibrary(module)
print('PASS: embedded and verified '+str(count)+' icon sizes in '+exe.name)
