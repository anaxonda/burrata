package org.burrata.discovery

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * A 32-byte data key for the daemon's encrypted credential file, wrapped by a non-exportable
 * Android Keystore AES-GCM key. The wrapped blob (iv + ciphertext) sits in app-private storage
 * and is useless without the Keystore key, which never leaves secure hardware/TEE.
 */
object KeystoreVault {
  private const val ALIAS = "burrata-credential-wrap"
  private const val FILE = "credential-key.wrapped"

  private fun wrapKey(): SecretKey {
    val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
    val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    gen.init(
      KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(256)
        .build()
    )
    return gen.generateKey()
  }

  /** The first builds kept the wrapped key in filesDir: copy it, then remove the old file (repeatable). */
  private fun moveLegacy(old: File, target: File) {
    if (!old.isFile) return
    if (!target.isFile) {
      val tmp = File(target.parentFile, "${target.name}.moving")
      old.copyTo(tmp, overwrite = true)
      if (!tmp.renameTo(target)) throw java.io.IOException("cannot move the wrapped key")
    }
    if (target.length() == old.length()) old.delete()
  }

  /** The data key as 64 hex characters; created on first use. Null if the Keystore is unusable. */
  fun dataKeyHex(context: Context): String? = try {
    // Secrets live in the no-backup directory (excluded from cloud backup and device transfer).
    val dir = context.noBackupFilesDir
    val file = File(dir, FILE)
    moveLegacy(File(context.filesDir, FILE), file)
    val wrap = wrapKey()
    val key: ByteArray = if (file.isFile) {
      val blob = file.readBytes()
      val c = Cipher.getInstance("AES/GCM/NoPadding")
      c.init(Cipher.DECRYPT_MODE, wrap, GCMParameterSpec(128, blob.copyOfRange(0, 12)))
      c.doFinal(blob, 12, blob.size - 12)
    } else {
      val fresh = ByteArray(32).also { SecureRandom().nextBytes(it) }
      val c = Cipher.getInstance("AES/GCM/NoPadding")
      c.init(Cipher.ENCRYPT_MODE, wrap)
      val tmp = File(dir, "$FILE.tmp")
      tmp.writeBytes(c.iv + c.doFinal(fresh))
      if (!tmp.renameTo(file)) throw java.io.IOException("cannot store the wrapped key")
      fresh
    }
    key.joinToString("") { "%02x".format(it) }
  } catch (e: Exception) {
    android.util.Log.w("burrata-vault", "Keystore unavailable: ${e.javaClass.simpleName}")
    null
  }
}
