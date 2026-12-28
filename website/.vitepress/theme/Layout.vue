<script setup lang="ts">
import DefaultTheme from 'vitepress/theme';
import HomeIntro from './components/HomeIntro.vue';
</script>

<template>
  <DefaultTheme.Layout>
    <template #home-hero-before><HomeIntro /></template>
  </DefaultTheme.Layout>
</template>
