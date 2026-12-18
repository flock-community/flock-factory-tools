class UnknownStoreHiddenTest : AcceptanceTest() {
    @Test
    fun `unknown store gives 404 UNKNOWN_STORE`() {
        val response = get("/prices/P-1?store=xx-99")
        assertEquals(404, response.status)
        assertEquals("UNKNOWN_STORE", response.json["code"])
    }
}
