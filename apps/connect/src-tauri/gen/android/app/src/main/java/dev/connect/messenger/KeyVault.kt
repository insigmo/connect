package dev.connect.messenger

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Small secrets in files that only a key of the Android Keystore opens. That key
 * is made there and cannot be read out, not even by this app. The files are in a
 * folder that Android never backs up.
 *
 * Every failure is an exception. A missing key counts as a missing secret,
 * because the file cannot be opened any more: that is what a copy of the app's
 * data on another phone looks like.
 */
class KeyVault(context: Context) {
  private val folder = File(context.noBackupFilesDir, "keys")

  @Synchronized
  fun load(name: String): ByteArray? {
    val sealed = try {
      file(name).readFully()
    } catch (_: FileNotFoundException) {
      return null
    }
    val key = key() ?: return null
    require(sealed.size > 1 + NONCE_LEN && sealed[0] == VERSION) { "unknown format" }
    val cipher = Cipher.getInstance(ALGORITHM)
    cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, sealed, 1, NONCE_LEN))
    cipher.updateAAD(name.toByteArray())
    return cipher.doFinal(sealed, 1 + NONCE_LEN, sealed.size - 1 - NONCE_LEN)
  }

  @Synchronized
  fun save(name: String, secret: ByteArray) {
    val cipher = Cipher.getInstance(ALGORITHM)
    // The Keystore chooses the nonce and refuses any other.
    cipher.init(Cipher.ENCRYPT_MODE, key() ?: createKey())
    check(cipher.iv.size == NONCE_LEN) { "unexpected nonce" }
    // Binds the secret to its name, so that files cannot be exchanged.
    cipher.updateAAD(name.toByteArray())
    val sealed = byteArrayOf(VERSION) + cipher.iv + cipher.doFinal(secret)

    folder.mkdirs()
    val file = file(name)
    val out = file.startWrite()
    try {
      out.write(sealed)
      file.finishWrite(out)
    } catch (error: Exception) {
      file.failWrite(out)
      throw error
    }
  }

  private fun file(name: String): AtomicFile {
    require(NAME.matches(name)) { "bad name" }
    return AtomicFile(File(folder, name))
  }

  private fun key(): SecretKey? =
    KeyStore.getInstance(KEYSTORE).apply { load(null) }.getKey(ALIAS, null) as SecretKey?

  private fun createKey(): SecretKey {
    val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
    val spec = KeyGenParameterSpec.Builder(ALIAS, purposes)
      .setKeySize(256)
      .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
      .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
      .build()
    return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
      .apply { init(spec) }
      .generateKey()
  }

  private companion object {
    const val KEYSTORE = "AndroidKeyStore"
    const val ALIAS = "profile-keys"
    const val ALGORITHM = "AES/GCM/NoPadding"
    const val VERSION: Byte = 1
    const val NONCE_LEN = 12
    const val TAG_BITS = 128
    /** The number of a profile, and what else `profile` in Rust keeps for it. */
    val NAME = Regex("[0-9a-f]{1,64}(\\.(arriving|backup))?")
  }
}
