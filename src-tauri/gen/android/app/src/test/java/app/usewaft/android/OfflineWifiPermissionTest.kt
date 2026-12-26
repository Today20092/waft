package app.usewaft.android

import app.tauri.annotation.TauriPlugin
import org.junit.Assert.assertEquals
import org.junit.Test

class OfflineWifiPermissionTest {
  @Test fun aGroupWithoutLocalNetworkAccessCannotCarryFilesOnAndroid17() {
    val permissions = WaftPlugin::class.java.getAnnotation(TauriPlugin::class.java)!!.permissions
    fun requested(api: Int) = permissions.single { it.alias == offlineWifiPermission(api) }.strings.toSet()

    val wifi = "android.permission.NEARBY_WIFI_DEVICES"
    assertEquals(setOf("android.permission.ACCESS_FINE_LOCATION", "android.permission.ACCESS_COARSE_LOCATION"), requested(32))
    assertEquals(setOf(wifi), requested(33))
    assertEquals(setOf(wifi), requested(36))
    assertEquals(setOf(wifi, "android.permission.ACCESS_LOCAL_NETWORK"), requested(37))
  }
}
