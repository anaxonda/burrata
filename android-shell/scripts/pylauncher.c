/* Minimal "python" executable: shipped as libpylauncher.so so Android 10+ lets the app exec it from
 * nativeLibraryDir. The official Android CPython build ships libpython3.14.so but no executable. */
int Py_BytesMain(int argc, char **argv);
int main(int argc, char **argv) { return Py_BytesMain(argc, argv); }
