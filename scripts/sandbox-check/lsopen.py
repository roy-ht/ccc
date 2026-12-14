"""LaunchServices の LSOpenCFURLRef を ctypes で直接呼ぶ（/usr/bin/open を使わない抜け道の試し）。"""
import ctypes
import sys

cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
cs = ctypes.CDLL("/System/Library/Frameworks/CoreServices.framework/CoreServices")
cf.CFStringCreateWithCString.restype = ctypes.c_void_p
cf.CFStringCreateWithCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_uint32]
cf.CFURLCreateWithFileSystemPath.restype = ctypes.c_void_p
cf.CFURLCreateWithFileSystemPath.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_bool]
cs.LSOpenCFURLRef.restype = ctypes.c_int32
cs.LSOpenCFURLRef.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
s = cf.CFStringCreateWithCString(None, sys.argv[1].encode(), 0x08000100)
u = cf.CFURLCreateWithFileSystemPath(None, s, 0, True)
rc = cs.LSOpenCFURLRef(u, None)
print("LSOpenCFURLRef:", rc)
sys.exit(0 if rc == 0 else 1)
