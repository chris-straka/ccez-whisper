# The native side calls back into nothing; keep the JNI entry points' class.
-keep class uk.ccez.whisper.Native { native <methods>; }
-keep class uk.ccez.whisper.Cohere { native <methods>; }
# ML Kit discovers these classes by name in the merged manifest.
-keep class com.google.mlkit.**.*Registrar { <init>(); }
-keep class * implements com.google.firebase.components.ComponentRegistrar { <init>(); }
