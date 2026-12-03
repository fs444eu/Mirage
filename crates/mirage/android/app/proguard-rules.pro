# Called from Rust over JNI (mobile.rs): keep the names and signatures.
-keep class app.mirage.browser.MainActivity {
    public void configure(java.lang.String, java.lang.String, java.lang.String);
    public java.lang.String look();
    public void setLook(java.lang.String);
    public java.lang.String palette();
    public boolean keepCookies();
    public void setKeepCookies(boolean);
    public void wipe();
}
