Read [AI_USAGE_POLICY.md](AI_USAGE_POLICY.md) before making changes.

This is Quadra's Android runtime: it loads Roblox's x86_64 Android client on Linux and plays it in VR through OpenXR.

There are some things to know before making changes:

- MOST IMPORTANT: Make the code as self explanatory as possible, no comments.
- Do not author or co-author commits, and do not open pull requests. A human makes and opens them.
- Write everything from scratch. Other Android-on-Linux projects may be run to compare behaviour, but their source is never read or copied.
- The Android library loader goes in `src/loader/`, bionic libc shims in `src/bionic/`, and the Java side Roblox talks to in `src/jni/`.
