# Record Labs Android R8 / ProGuard keep rules

-keep class com.recordlabs.rust.** { *; }
-keepclassmembers class com.recordlabs.rust.** { *; }

-keep class com.google.androidgamesdk.** { *; }
-keep class androidx.core.graphics.Insets { *; }
-keep class androidx.core.view.WindowInsetsCompat$Type { *; }
-keep class androidx.media.** { *; }
-keep class android.support.v4.media.** { *; }

-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}
