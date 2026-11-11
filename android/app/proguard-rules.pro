# The Rust core calls these by name over JNI.
-keep class org.omarchy.mail.core.Core { *; }
-keep class * implements org.omarchy.mail.core.CoreListener { void onEvent(java.lang.String); }
-keep interface org.omarchy.mail.core.CoreListener { *; }

# The rich-text editor's JavaScript bridge is called by name from the page.
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}

# WorkManager's Room database is created reflectively.
-keep class * extends androidx.room.RoomDatabase { <init>(); }
-keep class androidx.work.impl.** { <init>(...); }
