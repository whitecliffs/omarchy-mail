# The Rust core calls these by name over JNI.
-keep class org.omarchy.mail.core.Core { *; }
-keep class * implements org.omarchy.mail.core.CoreListener { void onEvent(java.lang.String); }
-keep interface org.omarchy.mail.core.CoreListener { *; }
