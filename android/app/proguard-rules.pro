# The native side calls back into nothing; keep the JNI entry points' class.
-keep class uk.ccez.whisper.Native { native <methods>; }
-keep class uk.ccez.whisper.Cohere { native <methods>; }
